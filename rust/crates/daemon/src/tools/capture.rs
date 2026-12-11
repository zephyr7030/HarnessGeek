//! `network.capture`: a capture is a task that writes classic little-endian microsecond PCAP, and
//! `read` (like `packet.decode` of a capture) reads such a file back.

use super::{Tools, network::decode_packet, tasks::Control};
use crate::network::{CaptureActivation, CaptureBackend, CaptureStep, MagiskCaptureBackend, PCAP_SNAPLEN};
use crate::platform::net_types::{PacketProtocol, PacketSummary};
use crate::tools::error::ErrorCode;
use crate::tools::filesystem_types::{FileTarget, FileTargetType};
use crate::tools::task_types::MotherTool;
use crate::tools::error::ToolError;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_PACKETS: u64 = 1_000_000;
const MAX_BYTES: u64 = 268_435_456;
const MAX_DURATION_MS: u64 = 3_600_000;
const MAX_READ_PACKETS: u32 = 5_000;
const MAGIC: u32 = 0xa1b2_c3d4;
const STOP_WAIT: Duration = Duration::from_secs(10);

pub(super) struct Limits {
    pub max_packets: u64,
    pub max_bytes: u64,
    pub max_duration_ms: u64,
}

pub(super) fn start(
    tools: &Arc<Tools>,
    interface: String,
    filter: Option<String>,
    limits: Limits,
    persist_to: Option<FileTarget>,
) -> Result<Value, ToolError> {
    let named = |value: &str| !value.is_empty() && !value.contains('\0');
    if !named(&interface) {
        return Err(ToolError::invalid(
            "network.capture start interface is out of bounds",
        ));
    }
    if filter.as_deref().is_some_and(|filter| !named(filter)) {
        return Err(ToolError::invalid(
            "network.capture start filter is out of bounds",
        ));
    }
    if !(1..=MAX_PACKETS).contains(&limits.max_packets) {
        return Err(ToolError::invalid(
            "network.capture start max_packets is out of bounds",
        ));
    }
    if !(1..=MAX_BYTES).contains(&limits.max_bytes) {
        return Err(ToolError::invalid(
            "network.capture start max_bytes is out of bounds",
        ));
    }
    if !(1..=MAX_DURATION_MS).contains(&limits.max_duration_ms) {
        return Err(ToolError::invalid(
            "network.capture start max_duration_ms is out of bounds",
        ));
    }
    let base = tools.base.clone();
    let task_id = tools.tasks.start(
        MotherTool::Network,
        "capture",
        move |capture_id, control, _| {
            capture(
                &base,
                capture_id,
                &interface,
                filter.as_deref(),
                &limits,
                persist_to,
                control,
            )
        },
    );
    Ok(json!({"operation": "start", "capture_id": task_id, "task_id": task_id}))
}

/// Captures until a stop, a bound or the end of the device; a cancellation keeps nothing.
fn capture(
    base: &Path,
    capture_id: &str,
    interface: &str,
    filter: Option<&str>,
    limits: &Limits,
    persist_to: Option<FileTarget>,
    control: &Control,
) -> Result<Value, ToolError> {
    let device_failure = |reason| ToolError::new(ErrorCode::CaptureFailed, reason);
    let mut device = MagiskCaptureBackend
        .open(interface, filter)
        .map_err(|_| device_failure("capture device cannot be opened"))?;
    let started = Instant::now();
    let captured = (|| {
        let link_type = match device.activate() {
            Ok(CaptureActivation::Active(link_type)) => link_type,
            Ok(CaptureActivation::NoPcapLinkType) => {
                return Err(ToolError::new(
                    ErrorCode::Unsupported,
                    "capture interface link type has no classic-PCAP representation",
                ));
            }
            Err(_) => return Err(device_failure("capture device cannot be activated")),
        };
        let mut stream = Vec::with_capacity(24);
        for field in [
            MAGIC.to_le_bytes(),
            [2, 0, 4, 0],
            [0; 4],
            [0; 4],
            PCAP_SNAPLEN.to_le_bytes(),
            link_type.to_le_bytes(),
        ] {
            stream.extend_from_slice(&field);
        }
        let (mut packets, mut bytes) = (0_u64, 0_u64);
        loop {
            if control.cancelled() {
                device.break_loop();
                return Err(ToolError::new(
                    ErrorCode::Cancelled,
                    "the capture was cancelled",
                ));
            }
            if control.stopping()
                || started.elapsed().as_millis() as u64 >= limits.max_duration_ms
                || packets >= limits.max_packets
            {
                return Ok((stream, packets, bytes));
            }
            match device.next_packet() {
                CaptureStep::Packet {
                    seconds,
                    microseconds,
                    original_len,
                    bytes: packet,
                } => {
                    // The capture stops at the first packet that would pass its bound.
                    if bytes + packet.len() as u64 > limits.max_bytes {
                        return Ok((stream, packets, bytes));
                    }
                    let kept = &packet[..packet.len().min(PCAP_SNAPLEN as usize)];
                    for field in [seconds, microseconds, kept.len() as u32, original_len] {
                        stream.extend_from_slice(&field.to_le_bytes());
                    }
                    stream.extend_from_slice(kept);
                    packets += 1;
                    bytes += packet.len() as u64;
                }
                CaptureStep::Timeout => {}
                CaptureStep::End => return Ok((stream, packets, bytes)),
                CaptureStep::Failed => {
                    return Err(device_failure("capture device failed to read a packet"));
                }
            }
        }
    })();
    let closed = device.close();
    let (stream, packets, bytes) = captured?;
    closed.map_err(|_| ToolError::new(ErrorCode::IoError, "capture device cannot be closed"))?;
    let destination = match persist_to {
        Some(target) => {
            if target.target_type != FileTargetType::Path || !target.value.starts_with('/') {
                return Err(ToolError::invalid(
                    "network.capture persist_to requires a path target",
                ));
            }
            super::write_atomically(Path::new(&target.value), &stream)?;
            target
        }
        None => {
            let path = super::artifacts::outputs(base).join(format!("{capture_id}.pcap"));
            super::write_atomically(&path, &stream)?;
            FileTarget {
                target_type: FileTargetType::Path,
                value: path.to_string_lossy().into_owned(),
            }
        }
    };
    Ok(json!({
        "operation": "capture_result",
        "capture_id": capture_id,
        "packets_captured": packets,
        "bytes_captured": bytes,
        "destination": destination,
    }))
}

/// Stops a running capture and returns what it captured.
pub(super) fn stop(tools: &Tools, capture_id: &str) -> Result<Value, ToolError> {
    let deadline = Instant::now() + STOP_WAIT;
    let mut asked = false;
    loop {
        let task = tools
            .tasks
            .get(capture_id)
            .filter(|task| task["tool"] == "network" && task["action"] == "capture")
            .ok_or_else(|| {
                ToolError::new(
                    ErrorCode::NotFound,
                    "capture identity is not a capture Task",
                )
            })?;
        if let Some(result) = task
            .get("result")
            .filter(|result| result["operation"] == "capture_result")
        {
            return Ok(result.clone());
        }
        if task["state"] != "running" {
            let code = task["error"]["code"]
                .as_str()
                .and_then(|code| serde_json::from_value(json!(code)).ok())
                .unwrap_or(ErrorCode::CaptureFailed);
            return Err(ToolError::new(
                code,
                "network capture has no retained result",
            ));
        }
        if !asked {
            tools.tasks.stop(capture_id);
            asked = true;
        }
        if Instant::now() >= deadline {
            return Err(ToolError::new(
                ErrorCode::Timeout,
                "network capture did not settle inside the stop bound",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One PCAP record: its index, time and captured bytes.
pub(super) struct Record {
    pub index: u64,
    seconds: u32,
    microseconds: u32,
    pub bytes: Vec<u8>,
}

/// The records of a whole capture file; a cut record is a damaged file, not a short one.
pub(super) fn records(target: &FileTarget) -> Result<Vec<Record>, ToolError> {
    if target.target_type != FileTargetType::Path {
        return Err(ToolError::new(
            ErrorCode::CapabilityUnavailable,
            "the daemon has no content-resolver capability for a capture file",
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&target.value)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| {
            let code = if error.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::IoError
            };
            ToolError::os(code, "output file I/O failed", &error)
        })?;
    let damaged = |reason| ToolError::new(ErrorCode::CaptureFailed, reason);
    let word =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    if bytes.len() < 24 || word(0) != MAGIC {
        return Err(damaged("capture stream is not a classic PCAP file"));
    }
    let (mut records, mut offset) = (Vec::new(), 24);
    while offset < bytes.len() {
        if bytes.len() - offset < 16 {
            return Err(damaged("capture stream has an incomplete record header"));
        }
        let length = word(offset + 8) as usize;
        if bytes.len() - offset - 16 < length {
            return Err(damaged("capture stream has an incomplete record"));
        }
        records.push(Record {
            index: records.len() as u64,
            seconds: word(offset),
            microseconds: word(offset + 4),
            bytes: bytes[offset + 16..offset + 16 + length].to_vec(),
        });
        offset += 16 + length;
    }
    Ok(records)
}

/// A window of packet summaries, as many as fit one frame.
pub(super) fn read(
    file: &FileTarget,
    offset_packet: u64,
    max_packets: u32,
    include_payload: bool,
) -> Result<Value, ToolError> {
    if !(1..=MAX_READ_PACKETS).contains(&max_packets) {
        return Err(ToolError::invalid(
            "network.capture read max_packets is out of bounds",
        ));
    }
    let records = records(file).map_err(|mut error| {
        if error.code == ErrorCode::NotFound {
            error.code = ErrorCode::IoError;
        }
        error
    })?;
    let start = usize::try_from(offset_packet)
        .unwrap_or(usize::MAX)
        .min(records.len());
    let end = start
        .saturating_add(max_packets as usize)
        .min(records.len());
    let packets = records[start..end]
        .iter()
        .map(|record| summary(record, include_payload))
        .collect::<Vec<_>>();
    let candidate = |count: usize| {
        let more = count < packets.len() || end < records.len();
        let mut result = json!({"packets": packets[..count], "truncated": more});
        if more {
            result["next_offset_packet"] = json!(offset_packet + count as u64);
        }
        result
    };
    let fits = |count: usize| {
        serde_json::to_vec(&candidate(count))
            .is_ok_and(|bytes| bytes.len() + 1_024 <= super::FRAME_LIMIT)
    };
    if !fits(0) {
        return Err(ToolError::new(
            ErrorCode::ResourceLimit,
            "network.capture read result exceeds the protocol frame limit",
        ));
    }
    let (mut low, mut high) = (0, packets.len());
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if fits(middle) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Ok(candidate(low))
}

fn summary(record: &Record, include_payload: bool) -> PacketSummary {
    let decoded = decode_packet(&record.bytes);
    let millis = i64::from(record.seconds) * 1_000 + i64::from(record.microseconds) / 1_000;
    PacketSummary {
        index: record.index,
        timestamp: chrono::DateTime::from_timestamp_millis(millis)
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        length: record.bytes.len() as u64,
        protocol: if decoded.tcp.is_some() {
            PacketProtocol::Tcp
        } else if decoded.udp.is_some() {
            PacketProtocol::Udp
        } else if decoded.icmp.is_some() {
            PacketProtocol::Icmp
        } else if decoded.ipv6.is_some() {
            PacketProtocol::Ipv6
        } else if decoded.ipv4.is_some() {
            PacketProtocol::Ipv4
        } else if decoded.ethernet.is_some() {
            PacketProtocol::Ethernet
        } else {
            PacketProtocol::Other
        },
        src_mac: decoded
            .ethernet
            .as_ref()
            .map(|header| header.src_mac.clone()),
        dst_mac: decoded
            .ethernet
            .as_ref()
            .map(|header| header.dst_mac.clone()),
        src_ip: decoded
            .ipv4
            .as_ref()
            .map(|header| header.src.clone())
            .or_else(|| decoded.ipv6.as_ref().map(|header| header.src.clone())),
        dst_ip: decoded
            .ipv4
            .as_ref()
            .map(|header| header.dst.clone())
            .or_else(|| decoded.ipv6.as_ref().map(|header| header.dst.clone())),
        src_port: decoded
            .tcp
            .as_ref()
            .map(|header| header.src_port)
            .or_else(|| decoded.udp.as_ref().map(|header| header.src_port)),
        dst_port: decoded
            .tcp
            .as_ref()
            .map(|header| header.dst_port)
            .or_else(|| decoded.udp.as_ref().map(|header| header.dst_port)),
        payload_preview_base64: include_payload.then_some(decoded.payload_preview_base64),
        payload_total_bytes: include_payload.then_some(decoded.payload_total_bytes),
        payload_truncated: include_payload.then_some(decoded.payload_truncated),
    }
}
