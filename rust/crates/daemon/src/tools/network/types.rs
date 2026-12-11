use crate::id::UuidV4;
use crate::tools::filesystem_types::FileTarget;
use serde::{Deserialize, Deserializer, Serialize, de};

fn d1() -> u32 {
    1
}

fn d10k() -> u64 {
    10_000
}

fn d200() -> u32 {
    200
}

fn d443() -> u16 {
    443
}

fn d5000() -> u64 {
    5_000
}

fn d60s() -> u64 {
    60_000
}

fn d64() -> u8 {
    64
}

fn d64m() -> u64 {
    67_108_864
}

fn d65535() -> u16 {
    65_535
}

string_enum!(NetworkScope{Interfaces=>"interfaces",Routes=>"routes",Dns=>"dns",Sockets=>"sockets",All=>"all"});
string_enum!(DnsRecordType{A=>"A",Aaaa=>"AAAA"});
#[allow(clippy::derivable_impls)]
impl Default for DnsRecordType {
    fn default() -> Self {
        Self::A
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum NetworkCall {
    #[serde(rename = "inspect")]
    Inspect(NetworkInspectInput),
    #[serde(rename = "capture")]
    Capture(NetworkCaptureInput),
    #[serde(rename = "packet")]
    Packet(NetworkPacketInput),
    #[serde(rename = "diagnose")]
    Diagnose(NetworkDiagnoseInput),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkInspectInput {
    pub scope: NetworkScope,
    #[serde(default = "d200")]
    pub max_entries: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum NetworkCaptureInput {
    #[serde(rename = "start")]
    Start {
        interface: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
        #[serde(default = "d10k")]
        max_packets: u64,
        #[serde(default = "d64m")]
        max_bytes: u64,
        #[serde(default = "d60s")]
        max_duration_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        persist_to: Option<FileTarget>,
    },
    #[serde(rename = "stop")]
    Stop { capture_id: UuidV4 },
    #[serde(rename = "read")]
    Read {
        file: FileTarget,
        #[serde(default)]
        offset_packet: u64,
        #[serde(default = "d200")]
        max_packets: u32,
        #[serde(default)]
        include_payload: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
pub enum PacketDecodeSource {
    Raw {
        raw_base64: String,
    },
    File {
        packet_file: FileTarget,
    },
    Capture {
        capture_file: FileTarget,
        index: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
pub enum PacketSource {
    Raw { raw_base64: String },
    File { packet_file: FileTarget },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EthernetBuild {
    pub src_mac: String,
    pub dst_mac: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "type")]
pub enum NetworkBuild {
    #[serde(rename = "ipv4")]
    Ipv4 {
        src: String,
        dst: String,
        #[serde(default = "d64")]
        ttl: u8,
        #[serde(default)]
        identification: u16,
        #[serde(default)]
        dont_fragment: bool,
    },
    #[serde(rename = "ipv6")]
    Ipv6 {
        src: String,
        dst: String,
        #[serde(default = "d64")]
        hop_limit: u8,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "type")]
pub enum TransportBuild {
    #[serde(rename = "tcp")]
    Tcp {
        src_port: u16,
        dst_port: u16,
        #[serde(default)]
        sequence: u32,
        #[serde(default)]
        acknowledgement: u32,
        #[serde(default)]
        flags: Vec<String>,
        #[serde(default = "d65535")]
        window: u16,
    },
    #[serde(rename = "udp")]
    Udp { src_port: u16, dst_port: u16 },
    #[serde(rename = "icmp")]
    Icmp { icmp_type: u8, code: u8 },
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum NetworkPacketInput {
    #[serde(rename = "decode")]
    Decode {
        #[serde(flatten)]
        source: PacketDecodeSource,
    },
    #[serde(rename = "build")]
    Build {
        #[serde(skip_serializing_if = "Option::is_none")]
        ethernet: Option<EthernetBuild>,
        network: NetworkBuild,
        transport: TransportBuild,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload_base64: Option<String>,
    },
    #[serde(rename = "inject")]
    Inject {
        interface: String,
        packet: PacketSource,
        #[serde(default = "d1")]
        count: u32,
        #[serde(default)]
        interval_ms: u64,
    },
}

/// Serde refuses every field of a flattened source under `deny_unknown_fields`, so the decode
/// source is read from explicit wire fields and must name exactly one R-NET-006 source.
impl<'de> Deserialize<'de> for NetworkPacketInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, tag = "operation")]
        enum Wire {
            #[serde(rename = "decode")]
            Decode {
                raw_base64: Option<String>,
                packet_file: Option<FileTarget>,
                capture_file: Option<FileTarget>,
                index: Option<u64>,
            },
            #[serde(rename = "build")]
            Build {
                ethernet: Option<EthernetBuild>,
                network: NetworkBuild,
                transport: TransportBuild,
                payload_base64: Option<String>,
            },
            #[serde(rename = "inject")]
            Inject {
                interface: String,
                packet: PacketSource,
                #[serde(default = "d1")]
                count: u32,
                #[serde(default)]
                interval_ms: u64,
            },
        }

        Ok(match Wire::deserialize(deserializer)? {
            Wire::Decode {
                raw_base64,
                packet_file,
                capture_file,
                index,
            } => {
                let source = match (raw_base64, packet_file, capture_file, index) {
                    (Some(raw_base64), None, None, None) => PacketDecodeSource::Raw { raw_base64 },
                    (None, Some(packet_file), None, None) => {
                        PacketDecodeSource::File { packet_file }
                    }
                    (None, None, Some(capture_file), Some(index)) => PacketDecodeSource::Capture {
                        capture_file,
                        index,
                    },
                    _ => {
                        return Err(de::Error::custom(
                            "network.packet decode requires exactly one of raw_base64, packet_file or capture_file with index",
                        ));
                    }
                };
                Self::Decode { source }
            }
            Wire::Build {
                ethernet,
                network,
                transport,
                payload_base64,
            } => Self::Build {
                ethernet,
                network,
                transport,
                payload_base64,
            },
            Wire::Inject {
                interface,
                packet,
                count,
                interval_ms,
            } => Self::Inject {
                interface,
                packet,
                count,
                interval_ms,
            },
        })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "test")]
pub enum NetworkDiagnoseInput {
    #[serde(rename = "connectivity")]
    Connectivity {},
    #[serde(rename = "dns")]
    Dns {
        name: String,
        #[serde(default)]
        record_type: DnsRecordType,
    },
    #[serde(rename = "tcp")]
    Tcp {
        host: String,
        port: u16,
        #[serde(default = "d5000")]
        timeout_ms: u64,
    },
    #[serde(rename = "tls")]
    Tls {
        host: String,
        #[serde(default = "d443")]
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        server_name: Option<String>,
        #[serde(default = "d5000")]
        timeout_ms: u64,
    },
    #[serde(rename = "route")]
    Route { destination_ip: String },
}

string_enum!(DiagnosticOutcome { Success=>"success", NotFound=>"not_found", Refused=>"refused", Timeout=>"timeout", Unreachable=>"unreachable", DnsError=>"dns_error", TlsError=>"tls_error", NoRoute=>"no_route" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "test")]
pub enum NetworkDiagnoseResult {
    #[serde(rename = "connectivity")]
    Connectivity {
        outcome: DiagnosticOutcome,
        duration_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        active_network_present: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_route_present: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dns_configured: Option<bool>,
    },
    #[serde(rename = "dns")]
    Dns {
        outcome: DiagnosticOutcome,
        duration_ms: u64,
        name: String,
        record_type: DnsRecordType,
        addresses: Vec<String>,
    },
    #[serde(rename = "tcp")]
    Tcp {
        outcome: DiagnosticOutcome,
        duration_ms: u64,
        host: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        remote_ip: Option<String>,
    },
    #[serde(rename = "tls")]
    Tls {
        outcome: DiagnosticOutcome,
        duration_ms: u64,
        host: String,
        port: u16,
        server_name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        remote_ip: Option<String>,
        certificate_verified: bool,
    },
    #[serde(rename = "route")]
    Route {
        outcome: DiagnosticOutcome,
        duration_ms: u64,
        destination_ip: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        interface: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gateway: Option<String>,
    },
}
