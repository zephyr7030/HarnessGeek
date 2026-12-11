//! R-NET-006: every public `network.packet` decode source reaches the typed input.

use daemon::tools::filesystem_types::{FileTarget, FileTargetType};
use daemon::tools::network_types::{NetworkPacketInput, PacketDecodeSource};
use serde_json::json;

fn parse(value: serde_json::Value) -> Result<NetworkPacketInput, serde_json::Error> {
    serde_json::from_value(value)
}

#[test]
fn every_decode_source_deserializes_to_its_typed_source() {
    let packet = FileTarget {
        target_type: FileTargetType::Path,
        value: "/tmp/test.packet".to_owned(),
    };
    let capture = FileTarget {
        target_type: FileTargetType::Path,
        value: "/tmp/test.pcap".to_owned(),
    };
    assert_eq!(
        parse(json!({"operation": "decode", "packet_file": packet})).unwrap(),
        NetworkPacketInput::Decode {
            source: PacketDecodeSource::File {
                packet_file: packet,
            },
        }
    );
    assert_eq!(
        parse(json!({"operation": "decode", "raw_base64": "AAAA"})).unwrap(),
        NetworkPacketInput::Decode {
            source: PacketDecodeSource::Raw {
                raw_base64: "AAAA".to_owned(),
            },
        }
    );
    assert_eq!(
        parse(json!({"operation": "decode", "capture_file": capture, "index": 3})).unwrap(),
        NetworkPacketInput::Decode {
            source: PacketDecodeSource::Capture {
                capture_file: capture,
                index: 3,
            },
        }
    );
}

#[test]
fn decode_refuses_mixed_partial_or_unknown_sources() {
    for value in [
        json!({"operation": "decode"}),
        json!({"operation": "decode", "raw_base64": "AAAA", "packet_file": {"type":"path", "value":"/tmp/test.packet"}}),
        json!({"operation": "decode", "capture_file": {"type":"path", "value":"/tmp/test.pcap"}}),
        json!({"operation": "decode", "index": 0}),
        json!({"operation": "decode", "packet_file": {"type":"path", "value":"/tmp/test.packet"}, "index": 0}),
        json!({"operation": "decode", "packet_file": {"type":"path", "value":"/tmp/test.packet"}, "extra": true}),
    ] {
        assert!(parse(value.clone()).is_err(), "{value} must be refused");
    }
}

#[test]
fn a_decoded_input_serializes_back_to_the_same_public_shape() {
    let value =
        json!({"operation": "decode", "packet_file": {"type":"path", "value":"/tmp/test.packet"}});
    assert_eq!(
        serde_json::to_value(parse(value.clone()).unwrap()).unwrap(),
        value
    );
}
