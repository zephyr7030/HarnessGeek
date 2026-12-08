//! `network` inspect, diagnose and packet: kernel facts through netlink and `/proc/net`, DNS
//! servers through the framework helper, probes from this process, packets through etherparse and
//! libpcap.

use super::Tools;
use crate::network::{
    CaptureActivation, CaptureBackend, LinkFacts, MagiskCaptureBackend, MagiskNetworkSource,
    NetworkHostSource, SOCKET_TABLES, complete_prefix, dns_servers_from_snapshot,
    interface_entries, link_facts, looked_up_route, parse_sockets, route_entries, route_prefix,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use contract::{
    DiagnosticOutcome, DnsRecordType, ErrorCode, EthernetBuild, EthernetHeader, FileTarget,
    FileTargetType, IcmpHeader, Ipv4Header, Ipv6Header, NetworkBuild, NetworkDiagnoseInput,
    NetworkDiagnoseResult, NetworkScope, PacketDecodeResult, PacketDecodeSource, PacketSource,
    TcpHeader, TransportBuild, UdpHeader,
};
use domain::DomainError;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_SCOPE_ENTRIES: u32 = 5_000;
const PAYLOAD_PREVIEW_BYTES: usize = 4_096;
const MAX_PACKET_BYTES: usize = 131_072;
const MAX_INJECT_COUNT: u32 = 100;
const MAX_INJECT_INTERVAL_MS: u64 = 60_000;
const PCAP_LINKTYPE_ETHERNET: u32 = 1;
const TCP_FLAG_ORDER: [&str; 8] = ["fin", "syn", "rst", "psh", "ack", "urg", "ece", "cwr"];

pub(super) fn inspect(
    tools: &Tools,
    scope: NetworkScope,
    max_entries: u32,
) -> Result<Value, DomainError> {
    if !(1..=MAX_SCOPE_ENTRIES).contains(&max_entries) {
        return Err(DomainError::invalid(
            "network.inspect max_entries is out of bounds",
        ));
    }
    let source = MagiskNetworkSource::new(tools.helper.clone());
    let families: &[&str] = match scope {
        NetworkScope::Interfaces => &["interfaces"],
        NetworkScope::Routes => &["routes"],
        NetworkScope::Dns => &["dns"],
        NetworkScope::Sockets => &["sockets"],
        NetworkScope::All => &["interfaces", "routes", "dns", "sockets"],
    };
    // Each family is its entries and whether its source left some out, or `None` when the
    // source could not establish it at all.
    let mut observed = Vec::new();
    for family in families {
        let established = match *family {
            "interfaces" => (|| {
                let (links, addresses) = (source.link_dump().ok()?, source.address_dump().ok()?);
                let facts = link_facts(
                    complete_prefix(&links.bytes),
                    complete_prefix(&addresses.bytes),
                )
                .ok()?;
                Some((
                    json_list(interface_entries(&facts)),
                    links.truncated || addresses.truncated,
                ))
            })(),
            "routes" => (|| {
                let (routes, links) = (source.route_dump().ok()?, source.link_dump().ok()?);
                let facts = link_facts(complete_prefix(&links.bytes), &[]).ok()?;
                let entries = route_entries(complete_prefix(&routes.bytes), &facts).ok()?;
                Some((json_list(entries), routes.truncated))
            })(),
            "dns" => dns_servers(tools).map(|servers| {
                let entries = servers
                    .into_iter()
                    .map(|server| json!({"server": server}))
                    .collect();
                (entries, false)
            }),
            _ => {
                // The union of the socket tables: a table this host cannot read leaves it
                // incomplete rather than silently shortened.
                let (mut entries, mut read, mut incomplete) = (Vec::new(), false, false);
                for table in SOCKET_TABLES {
                    match source.socket_text(table) {
                        Ok(Some(text)) => {
                            read = true;
                            entries.extend(json_list(parse_sockets(table, &text)));
                        }
                        _ => incomplete = true,
                    }
                }
                read.then_some((entries, incomplete))
            }
        };
        observed.push((*family, established));
    }
    let build = |counts: &[usize]| {
        let mut result = json!({"availability": {}, "truncated": {}});
        for ((family, established), count) in observed.iter().zip(counts) {
            match established {
                Some((entries, truncated)) => {
                    result["availability"][family] = json!({"state": "available"});
                    result[family] = json!(entries[..*count]);
                    result["truncated"][family] = json!(*truncated || *count < entries.len());
                }
                None => {
                    result["availability"][family] =
                        json!({"state": "unknown", "reason": "SOURCE_UNRESOLVED"});
                }
            }
        }
        result
    };
    let mut counts = observed
        .iter()
        .map(|(_, established)| {
            established
                .as_ref()
                .map_or(0, |(entries, _)| entries.len().min(max_entries as usize))
        })
        .collect::<Vec<_>>();
    // Arrays the frame cannot hold are shortened, each to the longest length that fits.
    while !fits(&build(&counts)) {
        let mut progressed = false;
        for index in 0..counts.len() {
            let (mut low, mut high) = (0, counts[index]);
            while low < high {
                let middle = low + (high - low).div_ceil(2);
                let mut probe = counts.clone();
                probe[index] = middle;
                if fits(&build(&probe)) {
                    low = middle;
                } else {
                    high = middle - 1;
                }
            }
            if low < counts[index] {
                counts[index] = low;
                progressed = true;
            }
        }
        if !progressed {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "network.inspect result exceeds the protocol frame limit",
            ));
        }
    }
    Ok(build(&counts))
}

fn json_list<T: serde::Serialize>(entries: Vec<T>) -> Vec<Value> {
    entries
        .into_iter()
        .filter_map(|entry| serde_json::to_value(entry).ok())
        .collect()
}

fn fits(value: &Value) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() + 1_024 <= super::FRAME_LIMIT)
}

fn dns_servers(tools: &Tools) -> Option<Vec<String>> {
    dns_servers_from_snapshot(&tools.helper.network_dns().ok()?)
}

pub(super) fn diagnose(tools: &Tools, input: &NetworkDiagnoseInput) -> Result<Value, DomainError> {
    let named = |value: &str, reason| {
        if value.is_empty() || value.contains('\0') {
            Err(DomainError::invalid(reason))
        } else {
            Ok(())
        }
    };
    let timeout = |port: u16, timeout_ms: u64, reason| {
        if port == 0 || !(100..=60_000).contains(&timeout_ms) {
            Err(DomainError::invalid(reason))
        } else {
            Ok(Duration::from_millis(timeout_ms))
        }
    };
    let started = Instant::now();
    let source = MagiskNetworkSource::new(tools.helper.clone());
    let links = || -> Result<Vec<LinkFacts>, DomainError> {
        let (links, addresses) = (source.link_dump()?, source.address_dump()?);
        link_facts(
            complete_prefix(&links.bytes),
            complete_prefix(&addresses.bytes),
        )
    };
    let result = match input {
        NetworkDiagnoseInput::Connectivity {} => {
            let links = links()?;
            let routes = route_entries(complete_prefix(&source.route_dump()?.bytes), &links)?;
            let active = links
                .iter()
                .any(|link| link.up && !link.loopback && !link.addresses.is_empty());
            let default_route = routes
                .iter()
                .any(|route| route_prefix(&route.destination) == Some(0));
            NetworkDiagnoseResult::Connectivity {
                outcome: if default_route {
                    DiagnosticOutcome::Success
                } else if active {
                    // An interface is up but the routing table holds no way out.
                    DiagnosticOutcome::NoRoute
                } else {
                    DiagnosticOutcome::Unreachable
                },
                duration_ms: elapsed_ms(started),
                active_network_present: Some(active),
                default_route_present: Some(default_route),
                dns_configured: dns_servers(tools).map(|servers| !servers.is_empty()),
            }
        }
        NetworkDiagnoseInput::Dns { name, record_type } => {
            named(name, "network.diagnose name is out of bounds")?;
            let addresses = resolve(name, 0).map(|found| {
                let mut addresses = Vec::new();
                for address in found {
                    let wanted = match record_type {
                        DnsRecordType::A => address.is_ipv4(),
                        DnsRecordType::Aaaa => address.is_ipv6(),
                    };
                    let text = address.ip().to_string();
                    if wanted && !addresses.contains(&text) {
                        addresses.push(text);
                    }
                }
                addresses
            });
            NetworkDiagnoseResult::Dns {
                outcome: match &addresses {
                    Err(()) => DiagnosticOutcome::DnsError,
                    Ok(found) if found.is_empty() => DiagnosticOutcome::NotFound,
                    Ok(_) => DiagnosticOutcome::Success,
                },
                duration_ms: elapsed_ms(started),
                name: name.clone(),
                record_type: *record_type,
                addresses: addresses.unwrap_or_default(),
            }
        }
        NetworkDiagnoseInput::Tcp {
            host,
            port,
            timeout_ms,
        } => {
            named(host, "network.diagnose host is out of bounds")?;
            let budget = timeout(
                *port,
                *timeout_ms,
                "network.diagnose tcp parameters are out of bounds",
            )?;
            let (outcome, remote_ip) = match connect(host, *port, budget) {
                Ok(stream) => (DiagnosticOutcome::Success, peer_ip(&stream)),
                Err(outcome) => (outcome, None),
            };
            NetworkDiagnoseResult::Tcp {
                outcome,
                duration_ms: elapsed_ms(started),
                host: host.clone(),
                port: *port,
                remote_ip,
            }
        }
        NetworkDiagnoseInput::Tls {
            host,
            port,
            server_name,
            timeout_ms,
        } => {
            named(host, "network.diagnose host is out of bounds")?;
            if let Some(server_name) = server_name {
                named(server_name, "network.diagnose server_name is out of bounds")?;
            }
            let budget = timeout(
                *port,
                *timeout_ms,
                "network.diagnose tls parameters are out of bounds",
            )?;
            let name = server_name.clone().unwrap_or_else(|| host.clone());
            let invalid = || DomainError::invalid("network.diagnose tls server name is invalid");
            let target =
                rustls::pki_types::ServerName::try_from(name.clone()).map_err(|_| invalid())?;
            let (outcome, remote_ip, certificate_verified) = match connect(host, *port, budget) {
                Err(outcome) => (outcome, None, false),
                Ok(socket) => {
                    let remote_ip = peer_ip(&socket);
                    let _ = socket.set_read_timeout(Some(budget));
                    let _ = socket.set_write_timeout(Some(budget));
                    let connection = rustls::ClientConnection::new(tls_config(), target)
                        .map_err(|_| invalid())?;
                    let mut stream = rustls::StreamOwned::new(connection, socket);
                    match stream.conn.complete_io(&mut stream.sock) {
                        Ok(_) => (DiagnosticOutcome::Success, remote_ip, true),
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) =>
                        {
                            (DiagnosticOutcome::Timeout, remote_ip, false)
                        }
                        Err(_) => (DiagnosticOutcome::TlsError, remote_ip, false),
                    }
                }
            };
            NetworkDiagnoseResult::Tls {
                outcome,
                duration_ms: elapsed_ms(started),
                host: host.clone(),
                port: *port,
                server_name: name,
                remote_ip,
                certificate_verified,
            }
        }
        NetworkDiagnoseInput::Route { destination_ip } => {
            named(
                destination_ip,
                "network.diagnose destination_ip is out of bounds",
            )?;
            let target = destination_ip.parse::<IpAddr>().map_err(|_| {
                DomainError::invalid("network.diagnose route destination_ip is not an IP address")
            })?;
            let links = links()?;
            let route = looked_up_route(complete_prefix(&source.route_lookup(target)?), &links)?;
            let (outcome, interface, gateway) = match route {
                Some(route) => (DiagnosticOutcome::Success, route.interface, route.gateway),
                // A destination the kernel has no route to is an outcome, not an error.
                None => (DiagnosticOutcome::NoRoute, None, None),
            };
            NetworkDiagnoseResult::Route {
                outcome,
                duration_ms: elapsed_ms(started),
                destination_ip: destination_ip.clone(),
                interface,
                gateway,
            }
        }
    };
    serde_json::to_value(result)
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "network result encoding failed"))
}

/// The one TLS policy: the pinned `ring` provider and the static Mozilla roots, no client
/// authentication and no bypass. The device's own and user CAs do not apply, and revocation is
/// not checked.
pub(super) fn tls_config() -> Arc<rustls::ClientConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, ()> {
    (host, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .map_err(|_| ())
}

/// Connects to one address at a time, in the resolver's order, within one budget.
fn connect(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, DiagnosticOutcome> {
    let deadline = Instant::now() + timeout;
    let mut failure = None;
    for address in resolve(host, port).map_err(|()| DiagnosticOutcome::DnsError)? {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            failure.get_or_insert(DiagnosticOutcome::Timeout);
            break;
        }
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                failure.get_or_insert(match error.kind() {
                    std::io::ErrorKind::ConnectionRefused => DiagnosticOutcome::Refused,
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                        DiagnosticOutcome::Timeout
                    }
                    _ => DiagnosticOutcome::Unreachable,
                });
            }
        }
    }
    Err(failure.unwrap_or(DiagnosticOutcome::Unreachable))
}

fn peer_ip(stream: &TcpStream) -> Option<String> {
    stream
        .peer_addr()
        .ok()
        .map(|address| address.ip().to_string())
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

/// Builds a packet from layers; etherparse computes every length, protocol number and checksum,
/// so no caller-supplied header byte survives. The bytes go to a packet file.
pub(super) fn build(
    tools: &Tools,
    ethernet: Option<&EthernetBuild>,
    network: &NetworkBuild,
    transport: &TransportBuild,
    payload_base64: Option<&str>,
) -> Result<Value, DomainError> {
    let payload = match payload_base64 {
        Some(encoded) => base64(encoded, "network.packet build payload_base64 is invalid")?,
        None => Vec::new(),
    };
    if payload.len() > MAX_PACKET_BYTES {
        return Err(DomainError::invalid(
            "network.packet build payload is out of bounds",
        ));
    }
    let ip_number = match (transport, network) {
        (TransportBuild::Tcp { .. }, _) => etherparse::IpNumber::TCP,
        (TransportBuild::Udp { .. }, _) => etherparse::IpNumber::UDP,
        (TransportBuild::Icmp { .. }, NetworkBuild::Ipv4 { .. }) => etherparse::IpNumber::ICMP,
        (TransportBuild::Icmp { .. }, NetworkBuild::Ipv6 { .. }) => etherparse::IpNumber::IPV6_ICMP,
    };
    let headers = match network {
        NetworkBuild::Ipv4 {
            src,
            dst,
            ttl,
            identification,
            dont_fragment,
        } => {
            let src = parse::<Ipv4Addr>(src, "network.packet build src is invalid")?;
            let dst = parse::<Ipv4Addr>(dst, "network.packet build dst is invalid")?;
            let mut header =
                etherparse::Ipv4Header::new(0, *ttl, ip_number, src.octets(), dst.octets())
                    .map_err(|_| {
                        DomainError::invalid("network.packet build ipv4 header is out of bounds")
                    })?;
            header.identification = *identification;
            header.dont_fragment = *dont_fragment;
            etherparse::IpHeaders::Ipv4(header, etherparse::Ipv4Extensions::default())
        }
        NetworkBuild::Ipv6 {
            src,
            dst,
            hop_limit,
        } => etherparse::IpHeaders::Ipv6(
            etherparse::Ipv6Header {
                traffic_class: 0,
                flow_label: etherparse::Ipv6FlowLabel::ZERO,
                payload_length: 0,
                next_header: ip_number,
                hop_limit: *hop_limit,
                source: parse::<Ipv6Addr>(src, "network.packet build src is invalid")?.octets(),
                destination: parse::<Ipv6Addr>(dst, "network.packet build dst is invalid")?
                    .octets(),
            },
            etherparse::Ipv6Extensions::default(),
        ),
    };
    let builder = match ethernet {
        Some(EthernetBuild { src_mac, dst_mac }) => etherparse::PacketBuilder::ethernet2(
            mac(src_mac, "network.packet build src_mac is invalid")?,
            mac(dst_mac, "network.packet build dst_mac is invalid")?,
        )
        .ip(headers),
        None => etherparse::PacketBuilder::ip(headers),
    };
    let mut buffer = Vec::new();
    let built = match transport {
        TransportBuild::Tcp {
            src_port,
            dst_port,
            sequence,
            acknowledgement,
            flags,
            window,
        } => {
            let mut set = [false; 8];
            for flag in flags {
                let index = TCP_FLAG_ORDER
                    .iter()
                    .position(|known| known == flag)
                    .ok_or_else(|| {
                        DomainError::invalid("network.packet build tcp flags are invalid")
                    })?;
                if std::mem::replace(&mut set[index], true) {
                    return Err(DomainError::invalid(
                        "network.packet build tcp flags are not unique",
                    ));
                }
            }
            let mut header = etherparse::TcpHeader::new(*src_port, *dst_port, *sequence, *window);
            header.acknowledgment_number = *acknowledgement;
            [
                header.fin, header.syn, header.rst, header.psh, header.ack, header.urg, header.ece,
                header.cwr,
            ] = set;
            builder
                .tcp_header(header)
                .write_to_vec(&mut buffer, &payload)
        }
        TransportBuild::Udp { src_port, dst_port } => builder
            .udp(*src_port, *dst_port)
            .write_to_vec(&mut buffer, &payload),
        TransportBuild::Icmp { icmp_type, code } => match network {
            NetworkBuild::Ipv4 { .. } => builder
                .icmpv4_raw(*icmp_type, *code, [0; 4])
                .write_to_vec(&mut buffer, &payload),
            NetworkBuild::Ipv6 { .. } => builder
                .icmpv6_raw(*icmp_type, *code, [0; 4])
                .write_to_vec(&mut buffer, &payload),
        },
    };
    built.map_err(|_| DomainError::invalid("network.packet build packet is not representable"))?;
    let file = packet_file(&tools.base, &uuid::Uuid::new_v4().hyphenated().to_string());
    write_private(&file, &buffer)?;
    Ok(json!({
        "packet_file": {"type": "path", "value": file.to_string_lossy()},
        "length": buffer.len(),
        "sha256": Sha256::digest(&buffer).iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
    }))
}

pub(super) fn decode(tools: &Tools, source: &PacketDecodeSource) -> Result<Value, DomainError> {
    let bytes = match source {
        PacketDecodeSource::Raw { raw_base64 } => {
            base64(raw_base64, "network.packet decode raw_base64 is invalid")?
        }
        PacketDecodeSource::File { packet_file } => read_packet_file(tools, packet_file)?,
        PacketDecodeSource::Capture {
            capture_file,
            index,
        } => super::capture::records(capture_file)?
            .into_iter()
            .find(|record| record.index == *index)
            .map(|record| record.bytes)
            .ok_or_else(|| {
                DomainError::new(ErrorCode::NotFound, "capture packet index is not present")
            })?,
    };
    if !(1..=MAX_PACKET_BYTES).contains(&bytes.len()) {
        return Err(DomainError::invalid(
            "network.packet decode packet length is out of bounds",
        ));
    }
    serde_json::to_value(decode_packet(&bytes))
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "network result encoding failed"))
}

/// Sends one packet `count` times through libpcap; the result is local send-path acceptance only.
pub(super) fn inject(
    tools: &Tools,
    interface: &str,
    packet: &PacketSource,
    count: u32,
    interval_ms: u64,
) -> Result<Value, DomainError> {
    if interface.is_empty() || interface.contains('\0') {
        return Err(DomainError::invalid(
            "network.packet inject interface is out of bounds",
        ));
    }
    if !(1..=MAX_INJECT_COUNT).contains(&count) {
        return Err(DomainError::invalid(
            "network.packet inject count is out of bounds",
        ));
    }
    if interval_ms > MAX_INJECT_INTERVAL_MS {
        return Err(DomainError::invalid(
            "network.packet inject interval_ms is out of bounds",
        ));
    }
    let packet = match packet {
        PacketSource::Raw { raw_base64 } => {
            base64(raw_base64, "network.packet inject raw_base64 is invalid")?
        }
        PacketSource::File { packet_file } => read_packet_file(tools, packet_file)?,
    };
    if !(1..=MAX_PACKET_BYTES).contains(&packet.len()) {
        return Err(DomainError::invalid(
            "network.packet inject packet length is out of bounds",
        ));
    }
    let device_failure = |reason| DomainError::new(ErrorCode::CaptureFailed, reason);
    let mut device = MagiskCaptureBackend
        .open(interface, None)
        .map_err(|_| device_failure("capture device cannot be opened"))?;
    // Injection writes the caller's bytes into the device's own framing, so it stays on the one
    // framing those bytes are checked for.
    let sent = match device.activate() {
        Ok(CaptureActivation::Active(PCAP_LINKTYPE_ETHERNET)) => (|| {
            let mut bytes_accepted = 0_u64;
            for repetition in 0..count {
                if repetition > 0 && interval_ms > 0 {
                    std::thread::sleep(Duration::from_millis(interval_ms));
                }
                let written = device
                    .inject(&packet)
                    .map_err(|_| device_failure("capture device cannot send a packet"))?;
                bytes_accepted += written as u64;
            }
            Ok(
                json!({"requested_packets": count, "accepted_packets": count, "bytes_accepted": bytes_accepted}),
            )
        })(),
        Ok(_) => Err(DomainError::new(
            ErrorCode::Unsupported,
            "packet injection requires an Ethernet interface",
        )),
        Err(_) => Err(device_failure("capture device cannot be activated")),
    };
    let closed = device.close();
    let sent = sent?;
    closed.map_err(|_| DomainError::new(ErrorCode::IoError, "capture device cannot be closed"))?;
    Ok(sent)
}

/// Decodes only the layers the bytes establish, by one link-layer rule, with a bounded payload
/// preview.
pub(super) fn decode_packet(bytes: &[u8]) -> PacketDecodeResult {
    let mut result = PacketDecodeResult {
        length: bytes.len() as u64,
        ethernet: None,
        ipv4: None,
        ipv6: None,
        tcp: None,
        udp: None,
        icmp: None,
        payload_preview_base64: String::new(),
        payload_total_bytes: 0,
        payload_truncated: false,
    };
    let mut payload = bytes;
    let sliced = match link_layer(bytes) {
        Some(true) => etherparse::SlicedPacket::from_ethernet(bytes).ok(),
        Some(false) => etherparse::SlicedPacket::from_ip(bytes).ok(),
        None => None,
    };
    if let Some(sliced) = &sliced {
        if let Some(etherparse::LinkSlice::Ethernet2(link)) = &sliced.link {
            let format = |mac: [u8; 6]| mac.map(|byte| format!("{byte:02x}")).join(":");
            result.ethernet = Some(EthernetHeader {
                src_mac: format(link.source()),
                dst_mac: format(link.destination()),
                ether_type: link.ether_type().0,
            });
            payload = link.payload().payload;
        }
        match &sliced.net {
            Some(etherparse::NetSlice::Ipv4(ip)) => {
                let header = ip.header();
                result.ipv4 = Some(Ipv4Header {
                    src: header.source_addr().to_string(),
                    dst: header.destination_addr().to_string(),
                    ttl: header.ttl(),
                    protocol: header.protocol().0,
                    identification: header.identification(),
                    dont_fragment: header.dont_fragment(),
                });
                payload = ip.payload().payload;
            }
            Some(etherparse::NetSlice::Ipv6(ip)) => {
                let header = ip.header();
                result.ipv6 = Some(Ipv6Header {
                    src: header.source_addr().to_string(),
                    dst: header.destination_addr().to_string(),
                    hop_limit: header.hop_limit(),
                    next_header: header.next_header().0,
                });
                payload = ip.payload().payload;
            }
            _ => {}
        }
        match &sliced.transport {
            Some(etherparse::TransportSlice::Tcp(tcp)) => {
                let set = [
                    tcp.fin(),
                    tcp.syn(),
                    tcp.rst(),
                    tcp.psh(),
                    tcp.ack(),
                    tcp.urg(),
                    tcp.ece(),
                    tcp.cwr(),
                ];
                result.tcp = Some(TcpHeader {
                    src_port: tcp.source_port(),
                    dst_port: tcp.destination_port(),
                    sequence: tcp.sequence_number(),
                    acknowledgement: tcp.acknowledgment_number(),
                    flags: TCP_FLAG_ORDER
                        .iter()
                        .zip(set)
                        .filter(|(_, set)| *set)
                        .map(|(name, _)| (*name).to_owned())
                        .collect(),
                    window: tcp.window_size(),
                });
                payload = tcp.payload();
            }
            Some(etherparse::TransportSlice::Udp(udp)) => {
                result.udp = Some(UdpHeader {
                    src_port: udp.source_port(),
                    dst_port: udp.destination_port(),
                });
                payload = udp.payload();
            }
            Some(etherparse::TransportSlice::Icmpv4(icmp)) => {
                result.icmp = Some(IcmpHeader {
                    icmp_type: icmp.type_u8(),
                    code: icmp.code_u8(),
                });
                payload = icmp.payload();
            }
            Some(etherparse::TransportSlice::Icmpv6(icmp)) => {
                result.icmp = Some(IcmpHeader {
                    icmp_type: icmp.type_u8(),
                    code: icmp.code_u8(),
                });
                payload = icmp.payload();
            }
            _ => {}
        }
    }
    let preview = payload.len().min(PAYLOAD_PREVIEW_BYTES);
    result.payload_preview_base64 = BASE64.encode(&payload[..preview]);
    result.payload_total_bytes = payload.len() as u64;
    result.payload_truncated = preview < payload.len();
    result
}

/// `Some(true)` for an Ethernet frame, `Some(false)` for bare IP. A self-consistent IP packet
/// wins, then a frame whose EtherType and embedded IP agree, then the IP version nibble.
fn link_layer(bytes: &[u8]) -> Option<bool> {
    let version = bytes.first().map(|byte| byte >> 4);
    let length = |at: usize| {
        bytes
            .get(at..at + 2)
            .map_or(0, |pair| u16::from_be_bytes([pair[0], pair[1]]) as usize)
    };
    let ip_exact = match version {
        Some(4) => bytes.len() >= 20 && length(2) == bytes.len(),
        Some(6) => bytes.len() >= 40 && 40 + length(4) == bytes.len(),
        _ => false,
    };
    if ip_exact {
        return Some(false);
    }
    let ethernet = bytes.len() >= 14 && {
        let inner = &bytes[14..];
        match length(12) {
            0x0800 => {
                inner.len() >= 20
                    && inner[0] >> 4 == 4
                    && u16::from_be_bytes([inner[2], inner[3]]) as usize <= inner.len()
            }
            0x86DD => inner.first().map(|byte| byte >> 4) == Some(6),
            0x0806 => true,
            _ => false,
        }
    };
    if ethernet {
        return Some(true);
    }
    matches!(version, Some(4 | 6)).then_some(false)
}

fn packet_file(base: &Path, id: &str) -> PathBuf {
    base.join("tmp/outputs").join(format!("{id}.packet"))
}

/// A packet file `build` wrote: only those, so the tool reads no other file through it.
fn read_packet_file(tools: &Tools, target: &FileTarget) -> Result<Vec<u8>, DomainError> {
    let path = Path::new(&target.value);
    let named = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| uuid::Uuid::parse_str(stem).is_ok())
        .is_some_and(|stem| {
            target.target_type == FileTargetType::Path && path == packet_file(&tools.base, stem)
        });
    if !named {
        return Err(DomainError::invalid(
            "packet_file must name a file returned by network.packet build",
        ));
    }
    let mut bytes = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .and_then(|file| {
            file.take(MAX_PACKET_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| {
            DomainError::os(ErrorCode::IoError, "packet file cannot be read", &error)
        })?;
    if bytes.len() > MAX_PACKET_BYTES {
        return Err(DomainError::invalid(
            "network.packet packet length is out of bounds",
        ));
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` in one step, readable by root alone.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), DomainError> {
    let failed =
        |error| DomainError::os(ErrorCode::IoError, "output file cannot be written", &error);
    let directory = path.parent().ok_or_else(|| {
        DomainError::new(ErrorCode::InternalError, "output file has no directory")
    })?;
    fs::create_dir_all(directory).map_err(failed)?;
    let temporary = path.with_extension("packet.tmp");
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(failed(error));
    }
    Ok(())
}

fn base64(encoded: &str, reason: &'static str) -> Result<Vec<u8>, DomainError> {
    BASE64
        .decode(encoded)
        .map_err(|_| DomainError::invalid(reason))
}

fn parse<T: std::str::FromStr>(value: &str, reason: &'static str) -> Result<T, DomainError> {
    value.parse().map_err(|_| DomainError::invalid(reason))
}

fn mac(value: &str, reason: &'static str) -> Result<[u8; 6], DomainError> {
    let parts = value.split(':').collect::<Vec<_>>();
    let mut mac = [0; 6];
    if parts.len() != 6 {
        return Err(DomainError::invalid(reason));
    }
    for (byte, part) in mac.iter_mut().zip(parts) {
        if part.len() != 2
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(DomainError::invalid(reason));
        }
        *byte = u8::from_str_radix(part, 16).map_err(|_| DomainError::invalid(reason))?;
    }
    Ok(mac)
}
