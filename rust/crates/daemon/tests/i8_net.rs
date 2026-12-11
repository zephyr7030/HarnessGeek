//! Device-independent tests of the daemon's network observations.

use daemon::platform::helper_types::FrameworkDefaultNetwork;
use daemon::error::ErrorCode;
#[cfg(not(target_os = "android"))]
use daemon::platform::pcap::CaptureBackend;
use daemon::platform::netlink::{
    DEFAULT_NETWORK_PROBES, LinkFacts, RouteChoice, SOCKET_TABLES, complete_prefix,
    enrich_native_default_transport, interface_entries, link_facts, looked_up_route,
    native_default_event_from_lookups, parse_sockets, reply_is_complete, route_entries,
    route_prefix, socket_protocol_for_table,
};
use daemon::error::ToolError;

fn padded(mut message: Vec<u8>) -> Vec<u8> {
    while !message.len().is_multiple_of(4) {
        message.push(0);
    }
    message
}

fn netlink_message(kind: u16, body: &[u8]) -> Vec<u8> {
    let length = (16 + body.len()) as u32;
    let mut message = Vec::new();
    message.extend_from_slice(&length.to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(&0u16.to_ne_bytes());
    message.extend_from_slice(&1u32.to_ne_bytes());
    message.extend_from_slice(&0u32.to_ne_bytes());
    message.extend_from_slice(body);
    padded(message)
}

fn netlink_done() -> Vec<u8> {
    netlink_message(3, &[])
}

fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
    let length = (4 + value.len()) as u16;
    let mut attribute = Vec::new();
    attribute.extend_from_slice(&length.to_ne_bytes());
    attribute.extend_from_slice(&kind.to_ne_bytes());
    attribute.extend_from_slice(value);
    padded(attribute)
}

fn name_attribute(name: &str) -> Vec<u8> {
    let mut value = name.as_bytes().to_vec();
    value.push(0);
    attribute(3, &value)
}

fn link_message(index: u32, flags: u32, name: &str, mtu: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(0);
    body.push(0);
    body.extend_from_slice(&1u16.to_ne_bytes());
    body.extend_from_slice(&index.to_ne_bytes());
    body.extend_from_slice(&flags.to_ne_bytes());
    body.extend_from_slice(&0u32.to_ne_bytes());
    body.extend_from_slice(&name_attribute(name));
    body.extend_from_slice(&attribute(4, &mtu.to_ne_bytes()));
    netlink_message(16, &body)
}

fn address_message(
    family: u8,
    prefix: u8,
    index: u32,
    local: &[u8],
    peer: Option<&[u8]>,
) -> Vec<u8> {
    let mut body = vec![family, prefix, 0, 0];
    body.extend_from_slice(&index.to_ne_bytes());
    body.extend_from_slice(&attribute(2, local));
    if let Some(peer) = peer {
        body.extend_from_slice(&attribute(1, peer));
    }
    netlink_message(20, &body)
}

fn route_message(family: u8, prefix: u8, flags: u32, attributes: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![family, prefix, 0, 0, 254, 3, 0, 1];
    body.extend_from_slice(&flags.to_ne_bytes());
    for attribute in attributes {
        body.extend_from_slice(attribute);
    }
    netlink_message(24, &body)
}

const IFF_UP: u32 = 0x1;
const IFF_LOOPBACK: u32 = 0x8;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;

/// The link and address dumps one ordinary Magisk host sees: a loopback device and an
/// addressed uplink.
fn link_dump() -> Vec<u8> {
    let mut dump = link_message(1, IFF_UP | IFF_LOOPBACK, "lo", 65_536);
    dump.extend_from_slice(&link_message(2, IFF_UP, "wlan0", 1_500));
    dump.extend_from_slice(&netlink_done());
    dump
}

fn address_dump() -> Vec<u8> {
    let mut dump = address_message(AF_INET, 8, 1, &[127, 0, 0, 1], None);
    dump.extend_from_slice(&address_message(AF_INET, 24, 2, &[192, 0, 2, 10], None));
    dump.extend_from_slice(&address_message(
        AF_INET6,
        64,
        2,
        &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        None,
    ));
    dump.extend_from_slice(&netlink_done());
    dump
}

fn route_dump() -> Vec<u8> {
    let mut dump = route_message(
        AF_INET,
        0,
        0,
        &[
            attribute(5, &[192, 0, 2, 1]),
            attribute(4, &2u32.to_ne_bytes()),
            attribute(6, &100u32.to_ne_bytes()),
        ],
    );
    dump.extend_from_slice(&route_message(
        AF_INET,
        24,
        0,
        &[
            attribute(1, &[192, 0, 2, 0]),
            attribute(4, &2u32.to_ne_bytes()),
        ],
    ));
    dump.extend_from_slice(&route_message(
        AF_INET6,
        0,
        0,
        &[
            attribute(5, &[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
            attribute(4, &2u32.to_ne_bytes()),
        ],
    ));
    dump.extend_from_slice(&netlink_done());
    dump
}

/// The kernel's answer to one route lookup: the route it takes, as `ip route get` prints it.
fn route_lookup_reply(destination: [u8; 4], interface: u32, gateway: Option<[u8; 4]>) -> Vec<u8> {
    let mut attributes = vec![
        attribute(1, &destination),
        attribute(4, &interface.to_ne_bytes()),
    ];
    if let Some(gateway) = gateway {
        attributes.push(attribute(5, &gateway));
    }
    route_message(AF_INET, 32, 0x200, &attributes)
}

/// The kernel's refusal of one route lookup, carrying the negative errno.
fn route_lookup_error(errno: i32) -> Vec<u8> {
    let mut body = (-errno).to_ne_bytes().to_vec();
    body.extend_from_slice(&[0; 16]);
    netlink_message(2, &body)
}

/// The row shapes `/proc/net/tcp` and its siblings report, in the kernel's own field order.
fn socket_table(rows: &[&str]) -> String {
    let mut text = String::from(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text
}

const LISTEN_ROW: &str = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0000000000000000 100 0 0 10 0";
const ESTABLISHED_ROW: &str = "   1: 0A0200C0:01BB 076433C6:15B3 01 00000000:00000000 00:00000000 00000000 10123        0 2 1 0000000000000000 20 4 30 10 -1";
const IPV6_LISTEN_ROW: &str = "   2: B80D0120000000000000000001000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 3 1 0000000000000000 100 0 0 10 0";
/// An address field that is neither the 8-character IPv4 width nor the 32-character IPv6
/// width, so the row is refused rather than guessed.
const MALFORMED_ROW: &str = "   3: 0100007F1:0050 0A0200C0:01BB 01 00000000:00000000 00:00000000 00000000  1000 0 4 1 0000000000000000 0 0 0 10 0";
/// A row too short to carry the fields this table reports.
const SHORT_ROW: &str = "   4: 0100007F 00000000:0000 0A";

#[test]
fn i8_net_g01_netlink_link_and_address_replies_become_exact_interface_facts() {
    let links = link_facts(&link_dump(), &address_dump()).expect("link facts");
    assert_eq!(links.len(), 2);
    assert_eq!(
        links[0],
        LinkFacts {
            index: 1,
            name: "lo".to_owned(),
            up: true,
            loopback: true,
            mtu: Some(65_536),
            addresses: vec![daemon::platform::net_types::InterfaceAddress {
                address: "127.0.0.1".to_owned(),
                prefix_length: Some(8),
            }],
        }
    );
    assert_eq!(
        links[1],
        LinkFacts {
            index: 2,
            name: "wlan0".to_owned(),
            up: true,
            loopback: false,
            mtu: Some(1_500),
            addresses: vec![
                daemon::platform::net_types::InterfaceAddress {
                    address: "192.0.2.10".to_owned(),
                    prefix_length: Some(24),
                },
                daemon::platform::net_types::InterfaceAddress {
                    address: "2001:db8::1".to_owned(),
                    prefix_length: Some(64),
                },
            ],
        }
    );

    let entries = interface_entries(&links);
    assert_eq!(entries[1].name, "wlan0");
    assert_eq!(entries[1].index, Some(2));
    assert_eq!(entries[1].up, Some(true));
    assert_eq!(entries[1].mtu, Some(1_500));
    assert_eq!(entries[0].addresses.len(), 1);

    // A link the kernel reports without a usable name is not reported at all.
    let mut unnamed = netlink_message(16, &[0u8; 16]);
    unnamed.extend_from_slice(&netlink_done());
    assert!(link_facts(&unnamed, &[]).expect("facts").is_empty());

    // An address for a link this host did not enumerate is not attached to a guessed link.
    let mut detached = address_message(AF_INET, 24, 99, &[192, 0, 2, 10], None);
    detached.extend_from_slice(&netlink_done());
    let links = link_facts(&link_dump(), &detached).expect("facts");
    assert_eq!(links[1].addresses.len(), 0);
}

#[test]
fn i8_net_g02_truncated_or_short_netlink_messages_are_rejected_not_guessed() {
    // A message whose declared length runs past the buffer is a short reply.
    let mut short = link_message(2, IFF_UP, "wlan0", 1_500);
    short.truncate(short.len() - 8);
    assert!(link_facts(&short, &[]).is_err());

    // A tail shorter than one message header is an incomplete reply.
    let mut partial = link_message(2, IFF_UP, "wlan0", 1_500);
    partial.extend_from_slice(&[0u8; 6]);
    assert!(link_facts(&partial, &[]).is_err());

    // A link message shorter than `ifinfomsg` cannot be read at all.
    assert!(link_facts(&netlink_message(16, &[0u8; 12]), &[]).is_err());

    // An attribute whose own length runs past its message is truncated.
    let mut body = vec![0u8; 16];
    body.extend_from_slice(&100u16.to_ne_bytes());
    body.extend_from_slice(&3u16.to_ne_bytes());
    assert!(link_facts(&netlink_message(16, &body), &[]).is_err());

    // A kernel refusal is an error, never an empty reply.
    assert!(link_facts(&netlink_message(2, &(-1i32).to_ne_bytes()), &[]).is_err());
    assert!(link_facts(&netlink_message(2, &(-2i32).to_ne_bytes()), &[]).is_err());

    // A dump without its own end-of-dump message is truncated, and the complete messages
    // before the cut are kept while the partial tail is dropped.
    let complete = link_message(2, IFF_UP, "wlan0", 1_500);
    let mut truncated = complete.clone();
    truncated.extend_from_slice(&complete[..10]);
    assert!(!reply_is_complete(&truncated));
    assert_eq!(complete_prefix(&truncated), complete.as_slice());
    assert!(reply_is_complete(&link_dump()));
}

#[test]
fn i8_net_g03_route_replies_become_exact_route_entries() {
    let links = link_facts(&link_dump(), &[]).expect("link facts");
    let routes = route_entries(&route_dump(), &links).expect("route entries");
    assert_eq!(routes.len(), 3);
    assert_eq!(routes[0].destination, "0.0.0.0/0");
    assert_eq!(routes[0].gateway.as_deref(), Some("192.0.2.1"));
    assert_eq!(routes[0].interface.as_deref(), Some("wlan0"));
    assert_eq!(routes[0].metric, Some(100));
    assert_eq!(routes[0].table, Some(254));
    assert_eq!(route_prefix(&routes[0].destination), Some(0));
    assert_eq!(routes[1].destination, "192.0.2.0/24");
    assert_eq!(routes[1].gateway, None);
    assert_eq!(routes[1].metric, None);
    assert_eq!(routes[2].destination, "::/0");
    assert_eq!(routes[2].gateway.as_deref(), Some("fe80::1"));
    assert_eq!(route_prefix(&routes[2].destination), Some(0));

    // A table above 255 is named by its attribute, as Android names each network's table.
    let mut per_network = route_message(
        AF_INET,
        0,
        0,
        &[
            attribute(4, &2u32.to_ne_bytes()),
            attribute(15, &1_012u32.to_ne_bytes()),
        ],
    );
    per_network.extend_from_slice(&netlink_done());
    let entries = route_entries(&per_network, &links).expect("routes");
    assert_eq!(entries[0].table, Some(1_012));

    // A lookup reply is the route the kernel takes, after its policy rules; its "no route"
    // answer is no route rather than a failure, and any other refusal is a failure.
    assert_eq!(
        looked_up_route(
            &route_lookup_reply([198, 51, 100, 7], 2, Some([192, 0, 2, 1])),
            &links
        )
        .expect("lookup"),
        Some(RouteChoice {
            interface: Some("wlan0".to_owned()),
            gateway: Some("192.0.2.1".to_owned()),
        }),
    );
    assert_eq!(
        looked_up_route(&route_lookup_error(101), &links).expect("lookup"),
        None
    );
    assert_eq!(
        looked_up_route(&route_lookup_error(113), &links).expect("lookup"),
        None
    );
    assert!(looked_up_route(&route_lookup_error(1), &links).is_err());

    // A routing-cache entry is not a routing-table entry.
    let mut cloned = route_message(AF_INET, 24, 0x200, &[attribute(4, &2u32.to_ne_bytes())]);
    cloned.extend_from_slice(&netlink_done());
    assert!(route_entries(&cloned, &links).expect("routes").is_empty());

    // A route whose egress interface this host did not enumerate omits the field instead of
    // naming a guessed one.
    let mut unknown = route_message(AF_INET, 24, 0, &[attribute(4, &99u32.to_ne_bytes())]);
    unknown.extend_from_slice(&netlink_done());
    let entries = route_entries(&unknown, &links).expect("routes");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].destination, "0.0.0.0/24");
    assert_eq!(entries[0].interface, None);

    // A route message short of `rtmsg` is refused rather than read past its end.
    assert!(route_entries(&netlink_message(24, &[0u8; 8]), &links).is_err());
}

#[test]
fn i8_net_g04_proc_net_tables_decode_exact_socket_facts() {
    assert_eq!(
        socket_protocol_for_table("tcp"),
        daemon::platform::net_types::SocketProtocol::Tcp
    );
    assert_eq!(
        socket_protocol_for_table("tcp6"),
        daemon::platform::net_types::SocketProtocol::Tcp
    );
    assert_eq!(
        socket_protocol_for_table("udp"),
        daemon::platform::net_types::SocketProtocol::Udp
    );
    assert_eq!(
        socket_protocol_for_table("udp6"),
        daemon::platform::net_types::SocketProtocol::Udp
    );
    assert_eq!(
        socket_protocol_for_table("packet"),
        daemon::platform::net_types::SocketProtocol::Other
    );
    assert_eq!(SOCKET_TABLES, ["tcp", "tcp6", "udp", "udp6"]);

    let text = socket_table(&[
        LISTEN_ROW,
        ESTABLISHED_ROW,
        IPV6_LISTEN_ROW,
        MALFORMED_ROW,
        SHORT_ROW,
    ]);
    let sockets = parse_sockets("tcp", &text);
    assert_eq!(sockets.len(), 3);

    assert_eq!(sockets[0].protocol, daemon::platform::net_types::SocketProtocol::Tcp);
    assert_eq!(sockets[0].local_address, "127.0.0.1");
    assert_eq!(sockets[0].local_port, Some(8080));
    assert_eq!(sockets[0].remote_address, None);
    assert_eq!(sockets[0].remote_port, None);
    assert_eq!(sockets[0].state.as_deref(), Some("LISTEN"));
    assert_eq!(sockets[0].uid, Some(1000));

    assert_eq!(sockets[1].local_address, "192.0.2.10");
    assert_eq!(sockets[1].local_port, Some(443));
    assert_eq!(sockets[1].remote_address.as_deref(), Some("198.51.100.7"));
    assert_eq!(sockets[1].remote_port, Some(5555));
    assert_eq!(sockets[1].state.as_deref(), Some("ESTABLISHED"));
    assert_eq!(sockets[1].uid, Some(10123));

    assert_eq!(sockets[2].local_address, "2001:db8::1");
    assert_eq!(sockets[2].local_port, Some(80));
    assert_eq!(sockets[2].remote_address, None);
    assert_eq!(sockets[2].state.as_deref(), Some("LISTEN"));
    assert_eq!(sockets[2].uid, Some(0));

    // The same table read as UDP keeps its rows but reports the other protocol.
    let udp = parse_sockets("udp", &text);
    assert_eq!(udp.len(), 3);
    assert_eq!(udp[1].protocol, daemon::platform::net_types::SocketProtocol::Udp);

    // A state the kernel's own table does not name is omitted rather than invented.
    let unnamed = socket_table(&[
        "   0: 0100007F:0050 00000000:0000 FF 00000000:00000000 00:00000000 00000000  1000 0 1 1 0000000000000000 100 0 0 10 0",
    ]);
    let sockets = parse_sockets("udp", &unnamed);
    assert_eq!(sockets.len(), 1);
    assert_eq!(sockets[0].state, None);
}

#[test]
fn i8_net_g16_native_default_source_is_the_interface_the_kernel_routes_internet_traffic_to() {
    let links = link_facts(&link_dump(), &address_dump()).expect("link facts");
    // The kernel's answer names the default network, whatever the dumped tables hold.
    let mut asked = Vec::new();
    let observed = native_default_event_from_lookups(&links, |target| {
        asked.push(target);
        Ok(route_lookup_reply([1, 1, 1, 1], 2, Some([192, 0, 2, 1])))
    })
    .expect("default route");
    assert_eq!(observed.network_id.as_deref(), Some("wlan0"));
    assert_eq!(
        observed.transport, None,
        "netlink does not establish Android transport"
    );
    assert_eq!(asked, [DEFAULT_NETWORK_PROBES[0]]);

    // No IPv4 route falls back to IPv6; no route in either family is an established loss.
    let mut asked = Vec::new();
    let lost = native_default_event_from_lookups(&links, |target| {
        asked.push(target);
        Ok(route_lookup_error(101))
    })
    .expect("established route loss");
    assert_eq!((lost.network_id, lost.transport), (None, None));
    assert_eq!(asked, DEFAULT_NETWORK_PROBES);

    // A route through an interface this host did not enumerate is not an established loss.
    assert_eq!(
        native_default_event_from_lookups(&links, |_| Ok(route_lookup_reply(
            [1, 1, 1, 1],
            99,
            None
        )))
        .expect_err("an unresolved interface is not an established loss")
        .code,
        ErrorCode::IoError,
    );

    // Helper transport failure degrades to transport=None while preserving kernel network_id.
    let mut with_helper_error = native_default_event_from_lookups(&links, |_| {
        Ok(route_lookup_reply([1, 1, 1, 1], 2, Some([192, 0, 2, 1])))
    })
    .expect("default route");
    let err = enrich_native_default_transport(&mut with_helper_error, || {
        Err(ToolError::new(
            ErrorCode::IoError,
            "framework helper unavailable",
        ))
    });
    assert!(err.is_some());
    assert_eq!(with_helper_error.network_id.as_deref(), Some("wlan0"));
    assert_eq!(with_helper_error.transport, None);

    // Matching interface applies transport; mismatched interface ignores stale helper transport.
    let mut matching = with_helper_error.clone();
    assert!(
        enrich_native_default_transport(&mut matching, || {
            Ok(FrameworkDefaultNetwork {
                interface_name: Some("wlan0".into()),
                transport: Some("wifi".into()),
            })
        })
        .is_none()
    );
    assert_eq!(matching.transport.as_deref(), Some("wifi"));

    let mut mismatched = with_helper_error;
    assert!(
        enrich_native_default_transport(&mut mismatched, || {
            Ok(FrameworkDefaultNetwork {
                interface_name: Some("rmnet0".into()),
                transport: Some("cellular".into()),
            })
        })
        .is_none()
    );
    assert_eq!(mismatched.transport, None);
}

#[cfg(not(target_os = "android"))]
#[test]
fn i8_net_host_build_capture_backend_refuses_every_open() {
    for interface in ["wlan0", "eth0", "any", "lo"] {
        for filter in [None, Some("tcp")] {
            let refused = daemon::platform::pcap::MagiskCaptureBackend
                .open(interface, filter)
                .err()
                .expect("a host build has no capture device");
            assert_eq!(
                refused,
                "packet capture backend is only available on Android"
            );
        }
    }
}
