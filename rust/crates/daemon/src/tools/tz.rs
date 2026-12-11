//! Android's tzdata index and the TZif data blocks it points to.

mod posix;

use crate::error::{ErrorCode, ToolError};
use chrono::{DateTime, FixedOffset, LocalResult, NaiveDateTime, Utc};
use posix::PosixRule;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

#[cfg(unix)]
use std::{fs, io, sync::OnceLock};

#[cfg(unix)]
const APEX_TZDATA: &str = "/apex/com.android.tzdata/etc/tz/tzdata";
#[cfg(unix)]
const SYSTEM_TZDATA: &str = "/system/usr/share/zoneinfo/tzdata";
const INDEX_ENTRY_SIZE: usize = 52;
const TZIF_HEADER_SIZE: usize = 44;

#[cfg(unix)]
pub(crate) fn zone(name: &str) -> Result<Arc<Zone>, ToolError> {
    static DATA: OnceLock<Result<TzData, ToolError>> = OnceLock::new();
    DATA.get_or_init(TzData::read)
        .as_ref()
        .map_err(Clone::clone)?
        .zone(name)
}

struct TzData {
    bytes: Vec<u8>,
    index: std::ops::Range<usize>,
    data: std::ops::Range<usize>,
    zones: Mutex<HashMap<String, Arc<Zone>>>,
}

impl TzData {
    #[cfg(unix)]
    fn read() -> Result<Self, ToolError> {
        let bytes = fs::read(APEX_TZDATA)
            .or_else(|error| match error.kind() {
                io::ErrorKind::NotFound => fs::read(SYSTEM_TZDATA),
                _ => Err(error),
            })
            .map_err(|error| {
                ToolError::os(ErrorCode::IoError, "cannot read Android tzdata", &error)
            })?;
        Self::parse(bytes).ok_or_else(corrupt)
    }

    fn parse(bytes: Vec<u8>) -> Option<Self> {
        if !bytes.starts_with(b"tzdata") || *bytes.get(11)? != 0 {
            return None;
        }
        let index = unsigned(&bytes, 12)?;
        let data = unsigned(&bytes, 16)?;
        let end = unsigned(&bytes, 20)?;
        if index < 24
            || end > bytes.len()
            || end < data
            || !data.checked_sub(index)?.is_multiple_of(INDEX_ENTRY_SIZE)
        {
            return None;
        }
        Some(Self {
            bytes,
            index: index..data,
            data: data..end,
            zones: Mutex::default(),
        })
    }

    fn zone(&self, name: &str) -> Result<Arc<Zone>, ToolError> {
        let mut zones = self.zones.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(zone) = zones.get(name) {
            return Ok(Arc::clone(zone));
        }
        let entry = self.bytes[self.index.clone()]
            .as_chunks::<INDEX_ENTRY_SIZE>()
            .0
            .iter()
            .find(|entry| entry[..40].split(|&byte| byte == 0).next() == Some(name.as_bytes()))
            .ok_or_else(|| ToolError::invalid("Automation timezone is not an IANA zone"))?;
        let record = || {
            let start = unsigned(entry, 40)?;
            let end = start.checked_add(unsigned(entry, 44)?)?;
            self.bytes[self.data.clone()].get(start..end)
        };
        let zone = Arc::new(record().and_then(Zone::parse).ok_or_else(corrupt)?);
        zones.insert(name.to_owned(), Arc::clone(&zone));
        Ok(zone)
    }
}

fn corrupt() -> ToolError {
    ToolError::new(ErrorCode::IoError, "Android tzdata is invalid")
}

fn unsigned(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

struct TzifBlock {
    version: u8,
    transitions: usize,
    types: usize,
    data_size: usize,
}

impl TzifBlock {
    fn header(bytes: &[u8], width: usize) -> Option<Self> {
        let header = bytes.get(..TZIF_HEADER_SIZE)?;
        if !header.starts_with(b"TZif") || !matches!(header[4], 0 | b'2'..=b'4') {
            return None;
        }
        let utc = unsigned(header, 20)?;
        let standard = unsigned(header, 24)?;
        let leaps = unsigned(header, 28)?;
        let transitions = unsigned(header, 32)?;
        let types = unsigned(header, 36)?;
        let designations = unsigned(header, 40)?;
        if !(1..=256).contains(&types)
            || ![0, types].contains(&utc)
            || ![0, types].contains(&standard)
        {
            return None;
        }
        let data_size = transitions
            .checked_mul(width + 1)?
            .checked_add(types * 6)?
            .checked_add(designations)?
            .checked_add(leaps.checked_mul(width + 4)?)?
            .checked_add(utc + standard)?;
        Some(Self {
            version: header[4],
            transitions,
            types,
            data_size,
        })
    }
}

pub(crate) struct Zone {
    offsets: Vec<FixedOffset>,
    transitions: Vec<(i64, FixedOffset)>,
    future: Option<PosixRule>,
}

impl Zone {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let first = TzifBlock::header(bytes, 4)?;
        let (bytes, block, width) = if first.version == 0 {
            (bytes, first, 4)
        } else {
            let second = bytes.get(TZIF_HEADER_SIZE.checked_add(first.data_size)?..)?;
            let block = TzifBlock::header(second, 8)?;
            if block.version != first.version {
                return None;
            }
            (second, block, 8)
        };
        let end = TZIF_HEADER_SIZE.checked_add(block.data_size)?;
        let data = bytes.get(TZIF_HEADER_SIZE..end)?;
        let transition_end = block.transitions * width;
        let index_end = transition_end + block.transitions;
        let mut offsets: Vec<_> = data[index_end..index_end + block.types * 6]
            .as_chunks::<6>()
            .0
            .iter()
            .map(|entry| FixedOffset::east_opt(i32::from_be_bytes(entry[..4].try_into().ok()?)))
            .collect::<Option<_>>()?;
        let transitions: Vec<_> = data[..transition_end]
            .chunks_exact(width)
            .zip(&data[transition_end..index_end])
            .map(|(time, &kind)| {
                let time = if width == 8 {
                    i64::from_be_bytes(time.try_into().ok()?)
                } else {
                    i64::from(i32::from_be_bytes(time.try_into().ok()?))
                };
                Some((time, *offsets.get(usize::from(kind))?))
            })
            .collect::<Option<_>>()?;
        if !transitions.windows(2).all(|pair| pair[0].0 < pair[1].0) {
            return None;
        }
        let future = if width == 8 {
            let footer = std::str::from_utf8(&bytes[end..]).ok()?;
            let rule = footer.strip_prefix('\n')?.strip_suffix('\n')?;
            if rule.is_empty() {
                None
            } else {
                Some(PosixRule::parse(rule)?)
            }
        } else {
            None
        };
        if let Some(rule) = &future {
            offsets.extend(rule.offsets());
        }
        Some(Self {
            offsets,
            transitions,
            future,
        })
    }

    pub(crate) fn offset_at(&self, utc: DateTime<Utc>) -> FixedOffset {
        let timestamp = utc.timestamp();
        if let Some(rule) = &self.future
            && self
                .transitions
                .last()
                .is_none_or(|&(last, _)| timestamp >= last)
        {
            return rule.offset_at(utc);
        }
        let next = self
            .transitions
            .partition_point(|&(time, _)| time <= timestamp);
        if next == 0 {
            self.offsets[0]
        } else {
            self.transitions[next - 1].1
        }
    }

    pub(crate) fn local_to_utc(&self, local: NaiveDateTime) -> LocalResult<DateTime<Utc>> {
        let mut result = LocalResult::None;
        for &offset in &self.offsets {
            let Some(value) = local.and_local_timezone(offset).single() else {
                continue;
            };
            let utc = value.to_utc();
            if self.offset_at(utc) == offset {
                result = match result {
                    LocalResult::None => LocalResult::Single(utc),
                    LocalResult::Single(previous) if previous != utc => {
                        LocalResult::Ambiguous(previous.min(utc), previous.max(utc))
                    }
                    LocalResult::Ambiguous(first, last) => {
                        LocalResult::Ambiguous(first.min(utc), last.max(utc))
                    }
                    same => same,
                };
            }
        }
        result
    }
}

#[cfg(test)]
impl Zone {
    pub(super) fn test_rule(footer: &str) -> Self {
        let future = PosixRule::parse(footer).expect("test TZ rule is valid");
        let offsets = future.offsets().collect();
        Self {
            offsets,
            transitions: Vec::new(),
            future: Some(future),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, TimeZone};

    fn tzif(footer: &str, transition: Option<(i64, i32)>) -> Vec<u8> {
        let mut first = Vec::new();
        let mut second = Vec::new();
        for (bytes, width) in [(&mut first, 4), (&mut second, 8)] {
            let transition = transition.filter(|_| width == 8);
            let mut header = [0; TZIF_HEADER_SIZE];
            header[..5].copy_from_slice(b"TZif2");
            header[35] = u8::from(transition.is_some());
            header[39] = 1 + u8::from(transition.is_some());
            header[43] = 4;
            bytes.extend(header);
            if let Some((timestamp, _)) = transition {
                bytes.extend(timestamp.to_be_bytes());
                bytes.push(1);
            }
            bytes.extend([0; 6]);
            if let Some((_, offset)) = transition {
                bytes.extend(offset.to_be_bytes());
                bytes.extend([0; 2]);
            }
            bytes.extend(b"UTC\0");
        }
        first.extend(second);
        first.extend(format!("\n{footer}\n").bytes());
        first
    }

    fn database(name: &str, record: &[u8]) -> TzData {
        let mut bytes = b"tzdata2025c\0".to_vec();
        let end_of_index = 24 + INDEX_ENTRY_SIZE as u32;
        for offset in [24, end_of_index, end_of_index + record.len() as u32] {
            bytes.extend(offset.to_be_bytes());
        }
        let mut entry = [0; INDEX_ENTRY_SIZE];
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[44..48].copy_from_slice(&(record.len() as u32).to_be_bytes());
        bytes.extend(entry);
        bytes.extend(record);
        TzData::parse(bytes).unwrap()
    }

    #[test]
    fn android_index_caches_the_64_bit_zone() {
        let timestamp = i64::from(i32::MAX) + 9000;
        let data = database("Test/Zone", &tzif("<+07>-7", Some((timestamp, 7 * 3600))));
        let zone = data.zone("Test/Zone").unwrap();
        assert!(Arc::ptr_eq(&zone, &data.zone("Test/Zone").unwrap()));
        assert_eq!(
            zone.offset_at(DateTime::from_timestamp(timestamp - 1, 0).unwrap())
                .local_minus_utc(),
            0
        );
        assert_eq!(
            zone.offset_at(DateTime::from_timestamp(timestamp, 0).unwrap())
                .local_minus_utc(),
            7 * 3600
        );
        assert_eq!(
            data.zone("Unknown").err().unwrap().code,
            ErrorCode::InvalidArgument
        );
        assert!(TzData::parse(b"tzdata2025c\0".to_vec()).is_none());
    }

    #[test]
    fn daylight_rules_match_the_reference_on_both_sides_of_transitions() {
        for (reference, footer, months) in [
            (
                chrono_tz::America::New_York,
                "EST5EDT,M3.2.0,M11.1.0",
                [3, 11],
            ),
            (
                chrono_tz::Europe::Berlin,
                "CET-1CEST,M3.5.0,M10.5.0/3",
                [3, 10],
            ),
            (
                chrono_tz::Australia::Sydney,
                "AEST-10AEDT,M10.1.0,M4.1.0/3",
                [4, 10],
            ),
        ] {
            let zone = Zone::parse(&tzif(footer, None)).unwrap();
            for year in [2024, 2026, 2040] {
                for month in months {
                    let start = Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0).unwrap();
                    for step in 0..31 * 24 {
                        let utc = start + TimeDelta::minutes(step * 60 + 30);
                        assert_eq!(
                            zone.offset_at(utc),
                            utc.with_timezone(&reference)
                                .fixed_offset()
                                .offset()
                                .to_owned(),
                            "{reference} {utc}"
                        );
                        let local = utc.naive_utc();
                        let expected = reference
                            .from_local_datetime(&local)
                            .map(|time| time.to_utc());
                        assert_eq!(zone.local_to_utc(local), expected, "{reference} {local}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_footer_encodes_transitions_beyond_the_reference_tables() {
        let zone = Zone::parse(&tzif("EST5EDT,M3.2.0,M11.1.0", None)).unwrap();
        let winter = Utc.with_ymd_and_hms(2107, 2, 5, 12, 0, 0).unwrap();
        let summer = Utc.with_ymd_and_hms(2107, 8, 5, 12, 0, 0).unwrap();
        assert_eq!(zone.offset_at(winter).local_minus_utc(), -5 * 3600);
        assert_eq!(zone.offset_at(summer).local_minus_utc(), -4 * 3600);
    }
}
