//! Kernel network observations and the native packet-capture backend.

use crate::platform::helper_types::FrameworkDefaultNetwork;
use crate::platform::net_types::{InterfaceAddress, InterfaceEntry, RouteEntry, SocketEntry, SocketProtocol};
use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(unix)]
use std::{
    fs,
    io::{Read as _, Write as _},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::net::UnixStream,
    thread::JoinHandle,
};
// ---------------------------------------------------------------------------------------
// Netlink reply parsing (S-NET-001): portable over the reply bytes, so a test drives it with
// scripted vectors and the syscall layer only has to produce those bytes.
// ---------------------------------------------------------------------------------------

#[cfg(unix)]
pub(crate) const PCAP_SNAPLEN: u32 = 65_535;
#[cfg(unix)]
pub(crate) const PCAP_LINKTYPE_ETHERNET: u32 = 1;
#[cfg(target_os = "android")]
const PCAP_LINKTYPE_RAW: u32 = 101;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DefaultNetwork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

const NLMSG_HEADER_BYTES: usize = 16;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_NEWADDR: u16 = 20;
const RTM_NEWROUTE: u16 = 24;
/// The dump requests, which the kernel answers with the `RTM_NEW*` messages above.
#[cfg(unix)]
const RTM_GETLINK: u16 = 18;
#[cfg(unix)]
const RTM_GETADDR: u16 = 22;
#[cfg(unix)]
const RTM_GETROUTE: u16 = 26;
const IFINFOMSG_BYTES: usize = 16;
const IFADDRMSG_BYTES: usize = 8;
const RTMSG_BYTES: usize = 12;
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;
const RTA_TABLE: u16 = 15;
const ENETUNREACH: i32 = 101;
const EHOSTUNREACH: i32 = 113;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;
const IFF_UP: u32 = 0x1;
const IFF_LOOPBACK: u32 = 0x8;
const RTM_F_CLONED: u32 = 0x200;

/// One interface as the kernel reported it, before the R-NET-002 projection drops the facts
/// the Contract has no field for.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkFacts {
    pub index: u32,
    pub name: String,
    pub up: bool,
    pub loopback: bool,
    pub mtu: Option<u32>,
    pub addresses: Vec<InterfaceAddress>,
}

/// One raw provider reply plus the source's own completeness fact. A dump the source could not
/// read to its end is reported as truncated rather than as a complete one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceDump {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

/// The Magisk host's observation surface. The real implementation performs this daemon's own
/// netlink queries, `/proc/net` reads and the authenticated companion's `LinkProperties` query;
/// a test supplies scripted byte vectors. A method that cannot establish its fact says so here,
/// and the inspect settlement turns that into the R-NET-002 `unknown` state with the family's
/// data omitted.
fn malformed(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::InternalError, reason)
}

fn io_error(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::IoError, reason)
}

fn netlink_error_reason(body: &[u8]) -> &'static str {
    if body.len() < 4 {
        return "netlink reply reported an error";
    }
    match i32::from_ne_bytes([body[0], body[1], body[2], body[3]]) {
        0 => "netlink reply was an unexpected acknowledgement",
        -1 => "netlink request is not permitted",
        -2 => "netlink request found no such target",
        -22 => "netlink request is not supported",
        _ => "netlink reply reported an error",
    }
}

/// Walks one netlink reply. Every message must be complete inside `bytes`: a message whose
/// declared length runs past the buffer is a short reply rather than a short read, so it is
/// rejected instead of being parsed as a guessed prefix.
fn walk_netlink<'a>(
    bytes: &'a [u8],
    mut visit: impl FnMut(u16, &'a [u8]) -> Result<(), ToolError>,
) -> Result<(), ToolError> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        if bytes.len() - offset < NLMSG_HEADER_BYTES {
            return Err(malformed("netlink reply has an incomplete message header"));
        }
        let header = &bytes[offset..offset + NLMSG_HEADER_BYTES];
        let length = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = u16::from_ne_bytes([header[4], header[5]]);
        if length < NLMSG_HEADER_BYTES || offset + length > bytes.len() {
            return Err(malformed("netlink reply has an incomplete message"));
        }
        let body = &bytes[offset + NLMSG_HEADER_BYTES..offset + length];
        if kind == NLMSG_DONE {
            return Ok(());
        }
        if kind == NLMSG_ERROR {
            return Err(ToolError::new(
                ErrorCode::InternalError,
                netlink_error_reason(body),
            ));
        }
        visit(kind, body)?;
        offset += (length + 3) & !3;
    }
    Ok(())
}

/// Whether one netlink reply already carries its own end-of-dump message. This is how the dump
/// loop knows the kernel has finished answering.
pub fn reply_is_complete(bytes: &[u8]) -> bool {
    let mut offset = 0usize;
    while bytes.len() - offset >= NLMSG_HEADER_BYTES {
        let header = &bytes[offset..offset + NLMSG_HEADER_BYTES];
        let length = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = u16::from_ne_bytes([header[4], header[5]]);
        if length < NLMSG_HEADER_BYTES || offset + length > bytes.len() {
            return false;
        }
        if kind == NLMSG_DONE || kind == NLMSG_ERROR {
            return true;
        }
        offset += (length + 3) & !3;
    }
    false
}

/// The prefix of one netlink reply that ends on a message boundary. A dump cut short by the
/// reader keeps every complete message and drops the partial tail, so the truncation stays the
/// source's fact to report instead of becoming a parse failure.
pub fn complete_prefix(bytes: &[u8]) -> &[u8] {
    let mut offset = 0usize;
    while bytes.len() - offset >= NLMSG_HEADER_BYTES {
        let header = &bytes[offset..offset + NLMSG_HEADER_BYTES];
        let length = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if length < NLMSG_HEADER_BYTES || offset + length > bytes.len() {
            break;
        }
        offset += (length + 3) & !3;
    }
    &bytes[..offset.min(bytes.len())]
}

fn for_each_attribute<'a>(
    mut body: &'a [u8],
    mut visit: impl FnMut(u16, &'a [u8]),
) -> Result<(), ToolError> {
    while body.len() >= 4 {
        let length = u16::from_ne_bytes([body[0], body[1]]) as usize;
        let kind = u16::from_ne_bytes([body[2], body[3]]);
        if length < 4 || length > body.len() {
            return Err(malformed("netlink attribute is truncated"));
        }
        visit(kind, &body[4..length]);
        let aligned = (length + 3) & !3;
        if aligned > body.len() {
            return Ok(());
        }
        body = &body[aligned..];
    }
    Ok(())
}

fn native_u32(value: &[u8]) -> Option<u32> {
    (value.len() == 4).then(|| u32::from_ne_bytes([value[0], value[1], value[2], value[3]]))
}

/// `IFLA_IFNAME` arrives NUL-terminated. A name that is not usable text leaves the link
/// unreportable rather than being invented.
fn interface_name(value: &[u8]) -> Option<String> {
    let value = value.strip_suffix(&[0]).unwrap_or(value);
    if value.is_empty() || value.contains(&0) {
        return None;
    }
    std::str::from_utf8(value).ok().map(str::to_owned)
}

fn address_text(family: u8, value: Option<&[u8]>) -> Option<String> {
    match (family, value) {
        (AF_INET, Some(value)) if value.len() == 4 => {
            Some(Ipv4Addr::new(value[0], value[1], value[2], value[3]).to_string())
        }
        (AF_INET6, Some(value)) if value.len() == 16 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(value);
            Some(Ipv6Addr::from(octets).to_string())
        }
        _ => None,
    }
}

/// The address and prefix one route message names. An absent `RTA_DST` is the default route,
/// whose canonical textual form is `0.0.0.0/0` or `::/0`.
fn route_destination(family: u8, prefix_length: u8, destination: Option<&[u8]>) -> Option<String> {
    let address = match (family, prefix_length) {
        (AF_INET, prefix) if prefix <= 32 => match destination {
            Some(value) if value.len() == 4 => {
                Ipv4Addr::new(value[0], value[1], value[2], value[3]).to_string()
            }
            Some(_) => return None,
            None => "0.0.0.0".to_owned(),
        },
        (AF_INET6, prefix) if prefix <= 128 => match destination {
            Some(value) if value.len() == 16 => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(value);
                Ipv6Addr::from(octets).to_string()
            }
            Some(_) => return None,
            None => "::".to_owned(),
        },
        _ => return None,
    };
    Some(format!("{address}/{prefix_length}"))
}

/// The interfaces, addresses and MTU facts of one `RTM_GETLINK` and one `RTM_GETADDR` reply.
pub fn link_facts(link_reply: &[u8], address_reply: &[u8]) -> Result<Vec<LinkFacts>, ToolError> {
    let mut links = Vec::new();
    walk_netlink(link_reply, |kind, body| {
        if kind != RTM_NEWLINK {
            return Ok(());
        }
        if body.len() < IFINFOMSG_BYTES {
            return Err(malformed("netlink link reply is truncated"));
        }
        let index = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
        let flags = u32::from_ne_bytes([body[8], body[9], body[10], body[11]]);
        let mut name = None;
        let mut mtu = None;
        for_each_attribute(&body[IFINFOMSG_BYTES..], |kind, value| match kind {
            IFLA_IFNAME if name.is_none() => name = interface_name(value),
            IFLA_MTU if mtu.is_none() => mtu = native_u32(value),
            _ => {}
        })?;
        if let Some(name) = name {
            links.push(LinkFacts {
                index,
                name,
                up: flags & IFF_UP != 0,
                loopback: flags & IFF_LOOPBACK != 0,
                mtu,
                addresses: Vec::new(),
            });
        }
        Ok(())
    })?;
    walk_netlink(address_reply, |kind, body| {
        if kind != RTM_NEWADDR {
            return Ok(());
        }
        if body.len() < IFADDRMSG_BYTES {
            return Err(malformed("netlink address reply is truncated"));
        }
        let family = body[0];
        let prefix_length = body[1];
        let index = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
        let mut local = None;
        let mut peer = None;
        for_each_attribute(&body[IFADDRMSG_BYTES..], |kind, value| match kind {
            IFA_LOCAL => local = Some(value),
            IFA_ADDRESS => peer = Some(value),
            _ => {}
        })?;
        // A point-to-point link reports the peer address in `IFA_ADDRESS` and its own in
        // `IFA_LOCAL`, so the local address is preferred and only falls back to the peer.
        let Some(text) = address_text(family, local.or(peer)) else {
            return Ok(());
        };
        if let Some(link) = links.iter_mut().find(|link| link.index == index) {
            link.addresses.push(InterfaceAddress {
                address: text,
                prefix_length: Some(prefix_length),
            });
        }
        Ok(())
    })?;
    Ok(links)
}

/// The R-NET-002 `interfaces` array of one link/address observation.
pub fn interface_entries(links: &[LinkFacts]) -> Vec<InterfaceEntry> {
    links
        .iter()
        .map(|link| InterfaceEntry {
            name: link.name.clone(),
            index: Some(link.index),
            up: Some(link.up),
            mtu: link.mtu,
            addresses: link.addresses.clone(),
        })
        .collect()
}

/// The R-NET-002 `routes` array of one `RTM_GETROUTE` reply. The interface name is resolved
/// against the link facts, so a route whose output interface this host did not enumerate omits
/// the field instead of naming a guessed one.
pub fn route_entries(
    route_reply: &[u8],
    links: &[LinkFacts],
) -> Result<Vec<RouteEntry>, ToolError> {
    let mut routes = Vec::new();
    walk_netlink(route_reply, |kind, body| {
        if kind != RTM_NEWROUTE {
            return Ok(());
        }
        if body.len() < RTMSG_BYTES {
            return Err(malformed("netlink route reply is truncated"));
        }
        let family = body[0];
        let prefix_length = body[1];
        let flags = u32::from_ne_bytes([body[8], body[9], body[10], body[11]]);
        // A cloned entry is a routing-cache result rather than a routing-table entry.
        if flags & RTM_F_CLONED != 0 {
            return Ok(());
        }
        let mut destination = None;
        let mut gateway = None;
        let mut output_index = None;
        let mut metric = None;
        // Tables above 255 are named only by the attribute; the header byte holds the rest.
        let mut table = u32::from(body[4]);
        for_each_attribute(&body[RTMSG_BYTES..], |kind, value| match kind {
            RTA_DST => destination = Some(value),
            RTA_GATEWAY => gateway = Some(value),
            RTA_OIF => output_index = native_u32(value).or(output_index),
            RTA_PRIORITY => metric = native_u32(value).or(metric),
            RTA_TABLE => table = native_u32(value).unwrap_or(table),
            _ => {}
        })?;
        let Some(destination) = route_destination(family, prefix_length, destination) else {
            return Ok(());
        };
        let interface = output_index.and_then(|index| {
            links
                .iter()
                .find(|link| link.index == index)
                .map(|link| link.name.clone())
        });
        routes.push(RouteEntry {
            destination,
            gateway: address_text(family, gateway),
            interface,
            metric: metric.map(u64::from),
            table: Some(table),
        });
        Ok(())
    })?;
    Ok(routes)
}

/// The prefix length one route entry's destination carries.
pub fn route_prefix(destination: &str) -> Option<u8> {
    destination.split_once('/')?.1.parse::<u8>().ok()
}

/// Where the kernel sends traffic for one destination.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteChoice {
    pub interface: Option<String>,
    pub gateway: Option<String>,
}

/// The output interface and gateway the kernel picks for one destination, from its
/// `RTM_GETROUTE` lookup reply. The kernel runs the policy rules first, so Android's
/// per-network tables resolve as this daemon's own traffic would; matching the dumped tables
/// by prefix cannot, since every network's table has its own default route. `None` is the
/// kernel's own "no route" answer.
pub fn looked_up_route(
    reply: &[u8],
    links: &[LinkFacts],
) -> Result<Option<RouteChoice>, ToolError> {
    if reply.len() >= NLMSG_HEADER_BYTES + 4
        && u16::from_ne_bytes([reply[4], reply[5]]) == NLMSG_ERROR
    {
        let errno = i32::from_ne_bytes([reply[16], reply[17], reply[18], reply[19]]);
        if errno == -ENETUNREACH || errno == -EHOSTUNREACH {
            return Ok(None);
        }
    }
    let mut found = None;
    walk_netlink(reply, |kind, body| {
        if kind != RTM_NEWROUTE || found.is_some() {
            return Ok(());
        }
        if body.len() < RTMSG_BYTES {
            return Err(malformed("netlink route reply is truncated"));
        }
        let family = body[0];
        let mut gateway = None;
        let mut output_index = None;
        for_each_attribute(&body[RTMSG_BYTES..], |kind, value| match kind {
            RTA_GATEWAY => gateway = Some(value),
            RTA_OIF => output_index = native_u32(value).or(output_index),
            _ => {}
        })?;
        let interface = output_index.and_then(|index| {
            links
                .iter()
                .find(|link| link.index == index)
                .map(|link| link.name.clone())
        });
        found = Some(RouteChoice {
            interface,
            gateway: address_text(family, gateway),
        });
        Ok(())
    })?;
    found
        .map(Some)
        .ok_or_else(|| malformed("netlink route lookup was not answered"))
}

// ---------------------------------------------------------------------------------------
// `/proc/net` socket tables (S-NET-001): portable text parsing.
// ---------------------------------------------------------------------------------------

/// The four socket tables this host reads, in the order it reads them.
pub const SOCKET_TABLES: [&str; 4] = ["tcp", "tcp6", "udp", "udp6"];

pub fn socket_protocol_for_table(table: &str) -> SocketProtocol {
    match table {
        "tcp" | "tcp6" => SocketProtocol::Tcp,
        "udp" | "udp6" => SocketProtocol::Udp,
        _ => SocketProtocol::Other,
    }
}

/// The kernel's own socket-state names (`include/net/tcp_states.h`), which is the token a
/// `/proc/net` row reports a state in. A value this table does not name is omitted rather than
/// invented.
fn socket_state_name(state: u8) -> Option<&'static str> {
    match state {
        1 => Some("ESTABLISHED"),
        2 => Some("SYN_SENT"),
        3 => Some("SYN_RECV"),
        4 => Some("FIN_WAIT1"),
        5 => Some("FIN_WAIT2"),
        6 => Some("TIME_WAIT"),
        7 => Some("CLOSE"),
        8 => Some("CLOSE_WAIT"),
        9 => Some("LAST_ACK"),
        10 => Some("LISTEN"),
        11 => Some("CLOSING"),
        12 => Some("NEW_SYN_RECV"),
        _ => None,
    }
}

/// One `/proc/net` address field. The address is host-endian hex in the kernel's own width and
/// the port is big-endian hex; a field that is neither width is refused rather than guessed.
fn proc_address(field: &str) -> Option<(String, u16)> {
    let (address, port) = field.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let text = match address.len() {
        8 => {
            let value = u32::from_str_radix(address, 16).ok()?;
            Ipv4Addr::from(value.to_le_bytes()).to_string()
        }
        32 => {
            let mut octets = [0u8; 16];
            for (index, chunk) in address.as_bytes().chunks(8).enumerate() {
                let value = u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
                octets[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            Ipv6Addr::from(octets).to_string()
        }
        _ => return None,
    };
    Some((text, port))
}

fn socket_entry(protocol: SocketProtocol, line: &str) -> Option<SocketEntry> {
    let fields = line.split_whitespace().collect::<Vec<_>>();
    if fields.len() < 8 {
        return None;
    }
    let (local_address, local_port) = proc_address(fields[1])?;
    let remote = match proc_address(fields[2]) {
        // An all-zero peer with port zero is the kernel's "not connected" row.
        Some((address, 0)) if address == "0.0.0.0" || address == "::" => None,
        other => other,
    };
    let state = u8::from_str_radix(fields[3], 16)
        .ok()
        .and_then(socket_state_name)
        .map(str::to_owned);
    Some(SocketEntry {
        protocol,
        local_address,
        local_port: Some(local_port),
        remote_address: remote.as_ref().map(|(address, _)| address.clone()),
        remote_port: remote.map(|(_, port)| port),
        state,
        uid: fields[7].parse::<u32>().ok(),
    })
}

/// One `/proc/net` table as R-NET-002 socket entries. A row this parser cannot decode is
/// skipped, so a malformed table never becomes an invented entry.
pub fn parse_sockets(table: &str, text: &str) -> Vec<SocketEntry> {
    let protocol = socket_protocol_for_table(table);
    text.lines()
        .filter_map(|line| socket_entry(protocol, line))
        .collect()
}

/// One capture device step. `Timeout` is the device's own read window expiring with nothing to
/// report, which is what lets the capture loop re-check its bounds while it waits.
#[derive(Debug)]
pub enum CaptureStep {
    Packet {
        seconds: u32,
        microseconds: u32,
        original_len: u32,
        bytes: Vec<u8>,
    },
    Timeout,
    End,
    Failed,
}

/// The outcome of activating one capture device. A device whose link type the classic-PCAP
/// format cannot express is refused as its own fact: the caller must not report a device fault
/// for a link type it can name, and it must not write a file that mislabels its records.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureActivation {
    /// The device is active; its records carry this PCAP link type.
    Active(u32),
    /// The device's link type has no classic-PCAP representation.
    NoPcapLinkType,
}

/// One open capture device. The real implementation is the bundled static libpcap adapter and a
/// test supplies a scripted one, so every bound and settlement above the seam is exercised
/// without a device. This is not a fallback path: on Android the Magisk host always installs the
/// libpcap adapter.
pub trait CaptureDevice: Send {
    fn activate(&mut self) -> Result<CaptureActivation, String>;
    fn next_packet(&mut self) -> CaptureStep;
    fn break_loop(&mut self);
    /// Sends one already-admitted packet and reports local send-path acceptance only.
    fn inject(&mut self, packet: &[u8]) -> Result<usize, String>;
    /// Closes the device. It is called exactly once per opened device, on every path.
    fn close(&mut self) -> Result<(), String>;
    /// The device's last error text, as libpcap's `pcap_geterr` reports it.
    fn error(&self) -> Option<String>;
}

pub trait CaptureBackend: Send + Sync {
    /// Opens one capture device without activating it, so a failed open has no side effect to
    /// clean up and activation stays a step the capture owner performs and can verify.
    fn open(&self, interface: &str, filter: Option<&str>)
    -> Result<Box<dyn CaptureDevice>, String>;
}

/// The capture device's own read window, in the units libpcap takes.
#[cfg(unix)]
const CAPTURE_READ_SLICE_MS: libc::c_int = 200;

// ---------------------------------------------------------------------------------------
// The libpcap adapter (S-NET-005). Every raw pointer and length of that C ABI lives inside this
// module and becomes bounded Rust-owned facts before it leaves.
// ---------------------------------------------------------------------------------------

/// The daemon's only capture backend: the one private adapter over the static libpcap it links
/// directly. It is an Android artifact, so it exists exactly where the daemon runs.
#[cfg(target_os = "android")]
pub use pcap_ffi::LibpcapBackend as MagiskCaptureBackend;

/// Host builds link no libpcap, so every open is refused; nothing substitutes host capture.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct MagiskCaptureBackend;

#[cfg(not(target_os = "android"))]
impl CaptureBackend for MagiskCaptureBackend {
    fn open(
        &self,
        _interface: &str,
        _filter: Option<&str>,
    ) -> Result<Box<dyn CaptureDevice>, String> {
        Err("packet capture backend is only available on Android".to_owned())
    }
}

#[cfg(target_os = "android")]
mod pcap_ffi {
    use super::{
        CAPTURE_READ_SLICE_MS, CaptureActivation, CaptureBackend, CaptureDevice, CaptureStep,
        PCAP_SNAPLEN,
    };
    use super::{PCAP_LINKTYPE_ETHERNET, PCAP_LINKTYPE_RAW};
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_uchar, c_uint, c_void},
        os::fd::RawFd,
        ptr,
    };

    /// `DLT_EN10MB` and `DLT_RAW`: the two link types the Runtime's PCAP file header can declare.
    /// `DLT_RAW` is one bare IPv4/IPv6 packet per record, which is what a TUN interface (a device
    /// running a VPN) reports; libpcap names that file link type `LINKTYPE_RAW`.
    const DLT_EN10MB: i32 = 1;
    const DLT_RAW: i32 = 12;
    const PCAP_ERRBUF_SIZE: usize = 256;

    #[repr(C)]
    struct PcapHandleOpaque {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct BpfProgram {
        length: c_uint,
        instructions: *mut c_void,
    }

    #[repr(C)]
    struct PcapPacketHeader {
        timestamp: libc::timeval,
        captured_length: u32,
        original_length: u32,
    }

    unsafe extern "C" {
        fn pcap_create(source: *const c_char, errbuf: *mut c_char) -> *mut PcapHandleOpaque;
        fn pcap_set_snaplen(handle: *mut PcapHandleOpaque, snaplen: c_int) -> c_int;
        fn pcap_set_promisc(handle: *mut PcapHandleOpaque, promiscuous: c_int) -> c_int;
        fn pcap_set_timeout(handle: *mut PcapHandleOpaque, milliseconds: c_int) -> c_int;
        fn pcap_set_immediate_mode(handle: *mut PcapHandleOpaque, immediate: c_int) -> c_int;
        fn pcap_activate(handle: *mut PcapHandleOpaque) -> c_int;
        fn pcap_setnonblock(
            handle: *mut PcapHandleOpaque,
            nonblock: c_int,
            errbuf: *mut c_char,
        ) -> c_int;
        fn pcap_get_selectable_fd(handle: *mut PcapHandleOpaque) -> RawFd;
        fn pcap_datalink(handle: *mut PcapHandleOpaque) -> c_int;
        fn pcap_compile(
            handle: *mut PcapHandleOpaque,
            program: *mut BpfProgram,
            expression: *const c_char,
            optimize: c_int,
            netmask: u32,
        ) -> c_int;
        fn pcap_setfilter(handle: *mut PcapHandleOpaque, program: *mut BpfProgram) -> c_int;
        fn pcap_freecode(program: *mut BpfProgram);
        fn pcap_next_ex(
            handle: *mut PcapHandleOpaque,
            header: *mut *mut PcapPacketHeader,
            data: *mut *const c_uchar,
        ) -> c_int;
        fn pcap_breakloop(handle: *mut PcapHandleOpaque);
        fn pcap_inject(handle: *mut PcapHandleOpaque, bytes: *const c_void, length: usize)
        -> c_int;
        fn pcap_geterr(handle: *mut PcapHandleOpaque) -> *mut c_char;
        fn pcap_close(handle: *mut PcapHandleOpaque);
    }

    #[derive(Clone)]
    pub struct LibpcapBackend;

    impl CaptureBackend for LibpcapBackend {
        fn open(
            &self,
            interface: &str,
            filter: Option<&str>,
        ) -> Result<Box<dyn CaptureDevice>, String> {
            Ok(Box::new(PcapDevice::open(interface, filter)?))
        }
    }

    /// The one owner of one native handle. `close` and `drop` both take the handle, so the
    /// native device is released exactly once on every path.
    struct PcapDevice {
        handle: Option<*mut PcapHandleOpaque>,
        /// The activated handle's own descriptor, on which one read window is waited out.
        /// libpcap reports it as a negative value until the handle is activated.
        readable: RawFd,
        filter: Option<CString>,
        error: Option<String>,
    }

    // SAFETY: the handle belongs to the one thread that drives this device. `open` creates it
    // inside that thread, every method here is called from it, and the device moves to another
    // thread only as the boxed `CaptureDevice` the capture task owns, never shared between two.
    unsafe impl Send for PcapDevice {}

    impl PcapDevice {
        fn open(interface: &str, filter: Option<&str>) -> Result<Self, String> {
            let filter = filter
                .map(|filter| {
                    CString::new(filter)
                        .map_err(|_| "capture filter is not a valid C string".to_owned())
                })
                .transpose()?;
            let source = CString::new(interface)
                .map_err(|_| "capture interface is not a valid C string".to_owned())?;
            let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
            let handle = unsafe { pcap_create(source.as_ptr(), errbuf.as_mut_ptr()) };
            if handle.is_null() {
                return Err(errbuf_text(&errbuf));
            }
            let device = Self {
                handle: Some(handle),
                readable: -1,
                filter,
                error: None,
            };
            // S-NET-003: non-promiscuous, snaplen 65,535. Immediate mode hands a packet over as
            // soon as the device delivers it, and the packet-buffer timeout is what the handle
            // states as its read window; on Linux that timeout does not time a read out while
            // immediate mode is set, which is why the wait itself happens on the descriptor
            // `activate` reports rather than inside a read.
            let settings = [
                ("snaplen", unsafe {
                    pcap_set_snaplen(handle, PCAP_SNAPLEN as c_int)
                }),
                ("promiscuous mode", unsafe { pcap_set_promisc(handle, 0) }),
                ("read window", unsafe {
                    pcap_set_timeout(handle, CAPTURE_READ_SLICE_MS)
                }),
                ("immediate mode", unsafe {
                    pcap_set_immediate_mode(handle, 1)
                }),
            ];
            for (name, result) in settings {
                if result != 0 {
                    // Returning here drops `device`, whose `Drop` releases the handle.
                    return Err(format!("capture device cannot set its {name}"));
                }
            }
            Ok(device)
        }

        fn handle(&self) -> Result<*mut PcapHandleOpaque, String> {
            self.handle
                .ok_or_else(|| "capture device is already closed".to_owned())
        }

        /// Records the device's own error text and returns it, so a failing step and the reason
        /// it failed are reported together.
        fn record_error(&mut self) -> String {
            let reason = self
                .handle
                .map(device_error)
                .unwrap_or_else(|| "capture device reported an error".to_owned());
            self.error = Some(reason.clone());
            reason
        }
    }

    impl CaptureDevice for PcapDevice {
        fn activate(&mut self) -> Result<CaptureActivation, String> {
            let handle = self.handle()?;
            if unsafe { pcap_activate(handle) } < 0 {
                return Err(self.record_error());
            }
            // Activation is what makes the handle readable within its own window, so a device
            // whose descriptor cannot bound a read is never handed to the capture loop: it
            // would hold that loop past its stop request and its time bound.
            let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
            if unsafe { pcap_setnonblock(handle, 1, errbuf.as_mut_ptr()) } != 0 {
                return Err(self.record_error());
            }
            self.readable = unsafe { pcap_get_selectable_fd(handle) };
            if self.readable < 0 {
                return Err(self.record_error());
            }
            let link_type = match unsafe { pcap_datalink(handle) } {
                DLT_EN10MB => PCAP_LINKTYPE_ETHERNET,
                DLT_RAW => PCAP_LINKTYPE_RAW,
                other => return Err(format!("capture device reports link type {other}")),
            };
            let Some(filter) = self.filter.as_ref() else {
                return Ok(CaptureActivation::Active(link_type));
            };
            let mut program = BpfProgram {
                length: 0,
                instructions: ptr::null_mut(),
            };
            if unsafe { pcap_compile(handle, &mut program, filter.as_ptr(), 1, 0) } != 0 {
                return Err(self.record_error());
            }
            let applied = unsafe { pcap_setfilter(handle, &mut program) };
            unsafe { pcap_freecode(&mut program) };
            if applied != 0 {
                return Err(self.record_error());
            }
            Ok(CaptureActivation::Active(link_type))
        }

        fn next_packet(&mut self) -> CaptureStep {
            let Ok(handle) = self.handle() else {
                self.error = Some("capture device is already closed".to_owned());
                return CaptureStep::Failed;
            };
            // One read window is waited out here, where it can end: the read below takes what
            // the device has already delivered and never waits for a packet that may not come,
            // so every step of the capture loop returns within its window and the loop can
            // honour a stop request, its time bound and its limits between steps.
            let mut readable = libc::pollfd {
                fd: self.readable,
                events: libc::POLLIN,
                revents: 0,
            };
            let waited = unsafe { libc::poll(&mut readable, 1, CAPTURE_READ_SLICE_MS) };
            if waited == 0 {
                return CaptureStep::Timeout;
            }
            if waited < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    // An interrupted wait leaves the device untouched, so the next step retries.
                    return CaptureStep::Timeout;
                }
                self.error = Some("capture device read window cannot be waited on".to_owned());
                return CaptureStep::Failed;
            }
            if readable.revents & libc::POLLIN == 0 {
                self.error = Some(format!(
                    "capture device reported readiness {:#x} without readable data",
                    readable.revents
                ));
                return CaptureStep::Failed;
            }
            let mut header: *mut PcapPacketHeader = ptr::null_mut();
            let mut data: *const c_uchar = ptr::null();
            match unsafe { pcap_next_ex(handle, &mut header, &mut data) } {
                1 => {}
                0 => return CaptureStep::Timeout,
                // `PCAP_ERROR_BREAK`: the loop was broken, which is the end of the capture.
                -2 => return CaptureStep::End,
                _ => {
                    self.record_error();
                    return CaptureStep::Failed;
                }
            }
            if header.is_null() || data.is_null() {
                // libpcap reported a packet without a header, so no length can be trusted.
                self.error = Some("capture device reported a packet without a header".to_owned());
                return CaptureStep::Failed;
            }
            let header = unsafe { &*header };
            let length = header.captured_length as usize;
            let bytes = unsafe { std::slice::from_raw_parts(data, length) }.to_vec();
            CaptureStep::Packet {
                seconds: u32::try_from(header.timestamp.tv_sec).unwrap_or(u32::MAX),
                microseconds: u32::try_from(header.timestamp.tv_usec).unwrap_or_default(),
                original_len: header.original_length,
                bytes,
            }
        }

        fn break_loop(&mut self) {
            if let Some(handle) = self.handle {
                unsafe { pcap_breakloop(handle) };
            }
        }

        fn inject(&mut self, packet: &[u8]) -> Result<usize, String> {
            let handle = self.handle()?;
            let written =
                unsafe { pcap_inject(handle, packet.as_ptr().cast::<c_void>(), packet.len()) };
            if written < 0 {
                return Err(self.record_error());
            }
            Ok(written as usize)
        }

        fn close(&mut self) -> Result<(), String> {
            match self.handle.take() {
                Some(handle) => {
                    self.readable = -1;
                    unsafe { pcap_close(handle) };
                    Ok(())
                }
                None => Err("capture device is already closed".to_owned()),
            }
        }

        fn error(&self) -> Option<String> {
            self.error.clone()
        }
    }

    impl Drop for PcapDevice {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                unsafe { pcap_close(handle) };
            }
        }
    }

    fn errbuf_text(buffer: &[c_char; PCAP_ERRBUF_SIZE]) -> String {
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    /// `pcap_geterr` returns a pointer into the handle's own error buffer, so the text is copied
    /// out before any further call.
    fn device_error(handle: *mut PcapHandleOpaque) -> String {
        let text = unsafe { pcap_geterr(handle) };
        if text.is_null() {
            return "capture device reported an error".to_owned();
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

// ---------------------------------------------------------------------------------------
// The Magisk host's own observation source.
// ---------------------------------------------------------------------------------------

/// How long one `recv` on the bounded netlink socket waits before the dump reports itself
/// truncated.
#[cfg(unix)]
const NETLINK_TIMEOUT_SECONDS: libc::time_t = 5;
/// The bounded netlink reply buffer. A dump larger than this is reported as truncated.
#[cfg(unix)]
const NETLINK_REPLY_BYTES: usize = 262_144;
/// The bounded `/proc/net/<table>` read.
#[cfg(unix)]
const SOCKET_TABLE_BYTES: u64 = 8 * 1024 * 1024;

/// The daemon's own netlink and socket observations.
#[cfg(unix)]
pub(crate) struct MagiskNetworkSource;

#[cfg(unix)]
impl MagiskNetworkSource {
    /// One `RTM_GETLINK`/`RTM_GETADDR`/`RTM_GETROUTE` dump.
    fn dump(kind: u16) -> Result<SourceDump, ToolError> {
        Self::exchange(&netlink_dump_request(kind), false)
    }

    /// One netlink request and its reply: a dump ends with its end-of-dump message, a [single]
    /// request with its one answer. Every raw syscall pointer stays inside this function; its
    /// result is bounded Rust-owned bytes plus the completeness fact the caller reports.
    fn exchange(request: &[u8], single: bool) -> Result<SourceDump, ToolError> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        let descriptor = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        };
        if descriptor < 0 {
            return Err(io_error("daemon netlink socket is unavailable"));
        }
        let socket = unsafe { OwnedFd::from_raw_fd(descriptor) };
        let raw = socket.as_raw_fd();
        let window = libc::timeval {
            tv_sec: NETLINK_TIMEOUT_SECONDS,
            tv_usec: 0,
        };
        if unsafe {
            libc::setsockopt(
                raw,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                std::ptr::from_ref(&window).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            )
        } != 0
        {
            return Err(io_error("daemon netlink socket cannot be bounded"));
        }
        // The kernel only reads the family of a netlink bind address; its padding is not a field
        // this daemon sets, so the address starts zeroed.
        let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as u16;
        if unsafe {
            libc::bind(
                raw,
                std::ptr::from_mut(&mut address).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        } != 0
        {
            return Err(io_error("daemon netlink socket cannot be bound"));
        }
        if unsafe { libc::send(raw, request.as_ptr().cast(), request.len(), 0) } < 0 {
            return Err(io_error("daemon netlink request cannot be sent"));
        }
        let mut bytes = vec![0u8; NETLINK_REPLY_BYTES];
        let mut filled = 0usize;
        let mut complete = false;
        while filled < bytes.len() && !complete {
            let count = unsafe {
                libc::recv(
                    raw,
                    bytes[filled..].as_mut_ptr().cast(),
                    bytes.len() - filled,
                    0,
                )
            };
            if count < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) {
                    break;
                }
                return Err(io_error("daemon netlink reply cannot be read"));
            }
            if count == 0 {
                break;
            }
            filled += count as usize;
            complete = if single {
                !complete_prefix(&bytes[..filled]).is_empty()
            } else {
                reply_is_complete(&bytes[..filled])
            };
        }
        if filled == 0 {
            // No reply at all establishes nothing, which is not an empty truncated dump.
            return Err(io_error("daemon netlink dump was not answered"));
        }
        bytes.truncate(filled);
        Ok(SourceDump {
            bytes,
            truncated: !complete,
        })
    }

    /// `/proc/net/<table>`. A table this host cannot see leaves its family unestablished rather
    /// than reporting an empty one.
    fn table(name: &str) -> Result<Option<String>, ToolError> {
        let mut text = String::new();
        match fs::File::open(format!("/proc/net/{name}")) {
            Ok(file) => {
                file.take(SOCKET_TABLE_BYTES)
                    .read_to_string(&mut text)
                    .map_err(|_| io_error("daemon socket table cannot be read"))?;
                Ok(Some(text))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(io_error("daemon socket table cannot be read")),
        }
    }
}

/// Projects the daemon's directly observed preferred default route into the event tuple.
/// The route's interface name is the native source identity; transport is omitted because
/// netlink does not establish Android's transport classification.
/// Internet destinations, one per family: the kernel resolves any global address through the
/// default network's table, so the interface it picks for these is the default network's.
pub const DEFAULT_NETWORK_PROBES: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
    IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
];

/// The default network as the interface the kernel routes Internet traffic through: IPv4
/// first, IPv6 when IPv4 has no route, none when neither has. Each network keeps its own
/// table with its own default route, so the dumped tables cannot say which one is in use.
pub fn native_default_event_from_lookups(
    links: &[LinkFacts],
    mut lookup: impl FnMut(IpAddr) -> Result<Vec<u8>, ToolError>,
) -> Result<DefaultNetwork, ToolError> {
    for target in DEFAULT_NETWORK_PROBES {
        let reply = lookup(target)?;
        if let Some(route) = looked_up_route(complete_prefix(&reply), links)? {
            let interface = route
                .interface
                .ok_or_else(|| io_error("default route interface is unavailable"))?;
            return Ok(DefaultNetwork { network_id: Some(interface), transport: None });
        }
    }
    Ok(DefaultNetwork::default())
}

/// Enriches a kernel-verified default-network observation with framework transport when the
/// helper names the same interface; helper failures remain non-fatal so kernel route facts stand.
pub fn enrich_native_default_transport(
    observed: &mut DefaultNetwork,
    lookup_framework: impl FnOnce() -> Result<FrameworkDefaultNetwork, ToolError>,
) -> Option<ToolError> {
    let interface = observed.network_id.as_ref()?;
    match lookup_framework() {
        Ok(framework) => {
            if framework.interface_name.as_ref() == Some(interface) {
                observed.transport = framework.transport;
            }
            None
        }
        Err(error) => Some(error),
    }
}

#[cfg(unix)]
fn observe_native_default(
    helper: &crate::android::HelperPort,
) -> Result<(DefaultNetwork, Option<ToolError>), ToolError> {
    let links = MagiskNetworkSource::dump(RTM_GETLINK)?;
    let addresses = MagiskNetworkSource::dump(RTM_GETADDR)?;
    if links.truncated || addresses.truncated {
        return Err(io_error("native default route observation is incomplete"));
    }
    let links = link_facts(&links.bytes, &addresses.bytes)?;
    let mut observed = native_default_event_from_lookups(&links, |target| {
        Ok(MagiskNetworkSource::exchange(&netlink_route_lookup_request(target), true)?.bytes)
    })?;
    let transport_error =
        enrich_native_default_transport(&mut observed, || helper.default_network());
    Ok((observed, transport_error))
}

#[cfg(unix)]
fn open_route_observer() -> Result<OwnedFd, ToolError> {
    let descriptor = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if descriptor < 0 {
        return Err(io_error("daemon route observer socket is unavailable"));
    }
    let socket = unsafe { OwnedFd::from_raw_fd(descriptor) };
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as u16;
    address.nl_groups = common::route_notification_mask();
    if unsafe {
        libc::bind(
            socket.as_raw_fd(),
            std::ptr::from_mut(&mut address).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    } != 0
    {
        return Err(io_error("daemon route observer cannot be bound"));
    }
    Ok(socket)
}

#[cfg(unix)]
fn run_route_observer(
    socket: OwnedFd,
    mut stop: UnixStream,
    sink: impl Fn(DefaultNetwork) -> Result<(), ToolError>,
    helper: crate::android::HelperPort,
) {
    let mut notification = [0u8; 8192];
    let mut last_error = None;
    let mut descriptors = [
        libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: stop.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    loop {
        let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as _, -1) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if descriptors[1].revents != 0 {
            let mut byte = [0u8; 1];
            let _ = stop.read(&mut byte);
            return;
        }
        if descriptors[0].revents == 0 {
            continue;
        }
        let mut drained = false;
        loop {
            let count = unsafe {
                libc::recv(
                    socket.as_raw_fd(),
                    notification.as_mut_ptr().cast(),
                    notification.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if count > 0 {
                drained = true;
                continue;
            }
            if count == 0 {
                eprintln!("harnessgeekd: default network route observer closed");
                return;
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                break;
            }
            match error.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::ENOBUFS) => {
                    drained = true;
                    if last_error != Some("route notification buffer overflow") {
                        eprintln!("harnessgeekd: route notification buffer overflow; resyncing");
                        last_error = Some("route notification buffer overflow");
                    }
                    break;
                }
                _ => {
                    eprintln!("harnessgeekd: default network route observer failed: {error}");
                    return;
                }
            }
        }
        if !drained {
            continue;
        }
        match observe_native_default(&helper).and_then(|(observed, transport_error)| {
            sink(observed)?;
            Ok(transport_error)
        }) {
            Ok(Some(error)) if last_error.as_ref() != Some(&error.reason) => {
                eprintln!(
                    "harnessgeekd: cannot classify default network transport: {}",
                    error.reason
                );
                last_error = Some(error.reason);
            }
            Ok(Some(_)) => {}
            Ok(None) => last_error = None,
            Err(error) if last_error.as_ref() != Some(&error.reason) => {
                eprintln!(
                    "harnessgeekd: cannot observe the default network: {}",
                    error.reason
                );
                last_error = Some(error.reason);
            }
            Err(_) => {}
        }
    }
}

#[cfg(unix)]
struct NativeRouteObserver {
    stop: UnixStream,
    thread: JoinHandle<()>,
}

/// Watches the default network: `sink` gets the current one at once and again after each route
/// change, on a thread that ends when the watch is dropped.
#[cfg(unix)]
pub(crate) fn watch_default_network(
    helper: crate::android::HelperPort,
    sink: impl Fn(DefaultNetwork) + Send + 'static,
) -> Result<RouteWatch, ToolError> {
    let socket = open_route_observer()?;
    let (observed, transport_error) = observe_native_default(&helper)?;
    if let Some(error) = transport_error {
        eprintln!(
            "harnessgeekd: cannot classify default network transport: {}",
            error.reason
        );
    }
    sink(observed);
    let (stop, stop_thread) = UnixStream::pair()
        .map_err(|_| io_error("native route observer stop channel is unavailable"))?;
    let thread = std::thread::Builder::new()
        .name("harnessgeek-network-default".to_owned())
        .spawn(move || {
            run_route_observer(
                socket,
                stop_thread,
                |observed| {
                    sink(observed);
                    Ok(())
                },
                helper,
            )
        })
        .map_err(|_| io_error("native route observer thread is unavailable"))?;
    Ok(RouteWatch(Some(NativeRouteObserver { stop, thread })))
}

#[cfg(unix)]
pub(crate) struct RouteWatch(Option<NativeRouteObserver>);

#[cfg(unix)]
impl Drop for RouteWatch {
    fn drop(&mut self) {
        if let Some(mut observer) = self.0.take() {
            let _ = observer.stop.write_all(&[1]);
            let _ = observer.thread.join();
        }
    }
}

#[cfg(unix)]
impl MagiskNetworkSource {
    pub(crate) fn link_dump(&self) -> Result<SourceDump, ToolError> {
        Self::dump(RTM_GETLINK)
    }

    pub(crate) fn address_dump(&self) -> Result<SourceDump, ToolError> {
        Self::dump(RTM_GETADDR)
    }

    pub(crate) fn route_dump(&self) -> Result<SourceDump, ToolError> {
        Self::dump(RTM_GETROUTE)
    }

    pub(crate) fn route_lookup(&self, target: IpAddr) -> Result<Vec<u8>, ToolError> {
        let reply = Self::exchange(&netlink_route_lookup_request(target), true)?;
        Ok(reply.bytes)
    }

    pub(crate) fn socket_text(&self, table: &str) -> Result<Option<String>, ToolError> {
        Self::table(table)
    }


}

/// `LinkProperties` DNS servers, in the `{"dns":[{"server":"..."}]}` reply shape the APK surface
/// and the framework helper encode. A snapshot without a usable `dns` array, or with an entry that
/// carries no server, leaves the family unestablished rather than reporting a shortened one.
pub fn dns_servers_from_snapshot(payload: &serde_json::Value) -> Option<Vec<String>> {
    payload
        .get("dns")?
        .as_array()?
        .iter()
        .map(|entry| entry.get("server")?.as_str().map(str::to_owned))
        .collect()
}

/// One dump request: the netlink header followed by the zeroed family header its kind reads.
/// rtnetlink silently drops a message shorter than that family header, so a header-only
/// request would never be answered. A zeroed family header asks for every address family.
#[cfg(unix)]
fn netlink_dump_request(kind: u16) -> Vec<u8> {
    let family_header = match kind {
        RTM_GETLINK => IFINFOMSG_BYTES,
        RTM_GETADDR => IFADDRMSG_BYTES,
        _ => RTMSG_BYTES,
    };
    let length = NLMSG_HEADER_BYTES + family_header;
    let mut request = Vec::with_capacity(length);
    request.extend_from_slice(&(length as u32).to_ne_bytes());
    request.extend_from_slice(&kind.to_ne_bytes());
    request.extend_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
    request.extend_from_slice(&0_u32.to_ne_bytes());
    request.extend_from_slice(&0_u32.to_ne_bytes());
    request.resize(length, 0);
    request
}

/// One route lookup: the netlink header, an `rtmsg` naming the family and a full-length
/// destination prefix (any table, any type), and the destination itself.
#[cfg(unix)]
fn netlink_route_lookup_request(target: IpAddr) -> Vec<u8> {
    let (family, address) = match target {
        IpAddr::V4(address) => (AF_INET, address.octets().to_vec()),
        IpAddr::V6(address) => (AF_INET6, address.octets().to_vec()),
    };
    let attribute_length = 4 + address.len();
    let length = NLMSG_HEADER_BYTES + RTMSG_BYTES + attribute_length;
    let mut request = Vec::with_capacity(length);
    request.extend_from_slice(&(length as u32).to_ne_bytes());
    request.extend_from_slice(&RTM_GETROUTE.to_ne_bytes());
    request.extend_from_slice(&NLM_F_REQUEST.to_ne_bytes());
    request.extend_from_slice(&0_u32.to_ne_bytes());
    request.extend_from_slice(&0_u32.to_ne_bytes());
    request.push(family);
    request.push((address.len() * 8) as u8);
    request.resize(NLMSG_HEADER_BYTES + RTMSG_BYTES, 0);
    request.extend_from_slice(&(attribute_length as u16).to_ne_bytes());
    request.extend_from_slice(&RTA_DST.to_ne_bytes());
    request.extend_from_slice(&address);
    request
}

#[cfg(unix)]
const NLM_F_REQUEST: u16 = 0x1;
#[cfg(unix)]
const NLM_F_DUMP: u16 = 0x300;
