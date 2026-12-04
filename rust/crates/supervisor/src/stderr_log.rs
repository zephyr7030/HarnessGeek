//! Where a daemon that dies without a word leaves the reason on disk. The supervisor owns this
//! file because it owns the daemon's stderr: the daemon writes fd 2 as any process does, and every
//! byte that reaches the pipe lands here under a bound, so a crash loop cannot fill the disk and a
//! silent death cannot go unexplained.

use chrono::{SecondsFormat, Utc};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

static WRITER: Mutex<()> = Mutex::new(());

/// The bytes one log file holds before the writer rotates to a fresh file.
pub const LOG_FILE_LIMIT_BYTES: u64 = 65_536;
/// The rotated files kept behind the current one; the oldest is discarded once the chain is full.
pub const LOG_BACKUP_FILES: usize = 2;
/// The file the supervisor writes the daemon's stderr to, inside the log directory it is given.
pub const LOG_FILE_NAME: &str = "daemon-stderr.log";
/// One read from the daemon's stderr: a stalled writer is drained at this size.
const DRAIN_CHUNK_BYTES: usize = 8_192;
/// Owner-only: the log directory and every log file are root's alone.
const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Appends `bytes` to the log in `directory`, rotating first whenever the current file would pass
/// [`LOG_FILE_LIMIT_BYTES`], so every file on disk stays within that limit and the bytes written
/// last always survive: a write larger than the limit fills the files it rotates through and loses
/// only its own oldest part.
pub fn append(directory: &Path, bytes: &[u8]) -> io::Result<()> {
    let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    // Only the log directory itself is created. Its parent is the App's canonical base: when App
    // data is cleared under a running supervisor, recreating that base as root would leave it owned
    // by root, and the daemon, which authenticates the App against that owner, would never connect.
    match fs::create_dir(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let path = directory.join(LOG_FILE_NAME);
    // The log sits inside the App's private data and is written as root, whose umask may be 0, so
    // the modes are set explicitly; this also narrows a directory or file an earlier version left
    // world-writable.
    restrict(directory, DIRECTORY_MODE)?;
    for index in 0..=LOG_BACKUP_FILES {
        let file = if index == 0 {
            path.clone()
        } else {
            backup_path(&path, index)
        };
        if file.exists() {
            restrict(&file, FILE_MODE)?;
        }
    }
    let mut written = file_len(&path)?;
    let mut file = open_append(&path)?;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        if written >= LOG_FILE_LIMIT_BYTES {
            drop(file);
            rotate(&path)?;
            file = open_append(&path)?;
            written = 0;
        }
        let room = remaining
            .len()
            .min(usize::try_from(LOG_FILE_LIMIT_BYTES - written).unwrap_or(remaining.len()));
        file.write_all(&remaining[..room])?;
        remaining = &remaining[room..];
        written += room as u64;
    }
    Ok(())
}

/// Returns the current UTC timestamp formatted as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn utc_timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

const TIMESTAMP_PREFIX_LEN: usize = 25;

fn has_utc_timestamp_prefix(line: &[u8]) -> bool {
    line.len() >= TIMESTAMP_PREFIX_LEN
        && line[4] == b'-'
        && line[7] == b'-'
        && line[10] == b'T'
        && line[13] == b':'
        && line[16] == b':'
        && line[19] == b'.'
        && line[23] == b'Z'
        && line[24] == b' '
        && line[..4].iter().all(u8::is_ascii_digit)
        && line[5..7].iter().all(u8::is_ascii_digit)
        && line[8..10].iter().all(u8::is_ascii_digit)
        && line[11..13].iter().all(u8::is_ascii_digit)
        && line[14..16].iter().all(u8::is_ascii_digit)
        && line[17..19].iter().all(u8::is_ascii_digit)
        && line[20..23].iter().all(u8::is_ascii_digit)
}

/// Reads `reader` to its end into the log in `directory`, prefixing each line without an existing
/// UTC millisecond timestamp with one. The daemon's stderr is drained for as long as the daemon
/// writes, so the process never blocks on a full pipe; once a write fails, the remaining bytes
/// are read and dropped — a log that cannot be written must not cost the daemon whose stderr it
/// describes.
pub fn drain(mut reader: impl Read, directory: &Path) {
    let mut log = Stream::new(directory.to_path_buf());
    let mut chunk = [0_u8; DRAIN_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => log.push(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

pub(crate) struct Stream {
    directory: PathBuf,
    writable: bool,
    at_line_start: bool,
    prefix: Vec<u8>,
}

impl Stream {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            writable: true,
            at_line_start: true,
            prefix: Vec::with_capacity(TIMESTAMP_PREFIX_LEN),
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        let Self {
            directory,
            writable,
            at_line_start,
            prefix,
        } = self;
        let write_bytes =
            |writable: &mut bool, bytes: &[u8]| write_bytes(directory, writable, bytes);
        let flush_prefix = |writable: &mut bool, at_line_start: &mut bool, prefix: &mut Vec<u8>| {
            flush_prefix(directory, writable, at_line_start, prefix);
        };
        let mut rest = bytes;
        while !rest.is_empty() {
            if *at_line_start {
                if let Some(newline) = rest.iter().position(|&byte| byte == b'\n') {
                    let take = newline + 1;
                    let remaining_cap = TIMESTAMP_PREFIX_LEN.saturating_sub(prefix.len());
                    if take <= remaining_cap {
                        prefix.extend_from_slice(&rest[..take]);
                        if prefix.len() > 1 {
                            flush_prefix(writable, at_line_start, prefix);
                        } else {
                            // Keep a bare empty line as `\n`.
                            write_bytes(writable, &prefix);
                            prefix.clear();
                        }
                        *at_line_start = true;
                        rest = &rest[take..];
                    } else {
                        prefix.extend_from_slice(&rest[..remaining_cap]);
                        flush_prefix(writable, at_line_start, prefix);
                        write_bytes(writable, &rest[remaining_cap..take]);
                        *at_line_start = true;
                        rest = &rest[take..];
                    }
                } else {
                    let need = TIMESTAMP_PREFIX_LEN.saturating_sub(prefix.len());
                    let take = need.min(rest.len());
                    prefix.extend_from_slice(&rest[..take]);
                    rest = &rest[take..];
                    if prefix.len() == TIMESTAMP_PREFIX_LEN {
                        flush_prefix(writable, at_line_start, prefix);
                    }
                }
            } else if let Some(newline) = rest.iter().position(|&byte| byte == b'\n') {
                let take = newline + 1;
                write_bytes(writable, &rest[..take]);
                *at_line_start = true;
                rest = &rest[take..];
            } else {
                write_bytes(writable, rest);
                rest = &[];
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        flush_prefix(
            &self.directory,
            &mut self.writable,
            &mut self.at_line_start,
            &mut self.prefix,
        );
    }
}

fn write_bytes(directory: &Path, writable: &mut bool, bytes: &[u8]) {
    if *writable && !bytes.is_empty() && append(directory, bytes).is_err() {
        *writable = false;
    }
}

fn flush_prefix(
    directory: &Path,
    writable: &mut bool,
    at_line_start: &mut bool,
    prefix: &mut Vec<u8>,
) {
    if prefix.is_empty() {
        return;
    }
    if *at_line_start {
        if !has_utc_timestamp_prefix(prefix) {
            let ts = format!("{} ", utc_timestamp());
            write_bytes(directory, writable, ts.as_bytes());
        }
        *at_line_start = false;
    }
    write_bytes(directory, writable, prefix);
    prefix.clear();
}

fn file_len(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(FILE_MODE);
    }
    let file = options.open(path)?;
    restrict(path, FILE_MODE)?;
    Ok(file)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn restrict(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Shifts the chain back by one, discarding the oldest file that the shift would overwrite.
fn rotate(path: &Path) -> io::Result<()> {
    for index in (1..LOG_BACKUP_FILES).rev() {
        let from = backup_path(path, index);
        if from.exists() {
            fs::rename(from, backup_path(path, index + 1))?;
        }
    }
    if path.exists() {
        fs::rename(path, backup_path(path, 1))?;
    }
    Ok(())
}

fn backup_path(path: &Path, index: usize) -> PathBuf {
    let mut shifted = path.as_os_str().to_owned();
    shifted.push(format!(".{index}"));
    PathBuf::from(shifted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, path::PathBuf};

    fn working_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "harnessgeek-supervisor-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&directory);
        directory
    }

    fn files(directory: &Path) -> Vec<PathBuf> {
        let mut found = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        found.sort();
        found
    }

    fn sizes(directory: &Path) -> Vec<u64> {
        files(directory)
            .iter()
            .map(|path| fs::metadata(path).unwrap().len())
            .collect()
    }

    #[test]
    fn i7_g13_stderr_log_rotates_within_its_limit_and_keeps_the_newest_bytes() {
        let directory = working_directory("stderr-log");
        let path = directory.join(LOG_FILE_NAME);
        let first = vec![b'a'; LOG_FILE_LIMIT_BYTES as usize];
        let second = vec![b'b'; LOG_FILE_LIMIT_BYTES as usize];
        let third = vec![b'c'; LOG_FILE_LIMIT_BYTES as usize];

        append(&directory, &first).unwrap();
        assert_eq!(sizes(&directory), [LOG_FILE_LIMIT_BYTES]);
        assert_eq!(fs::read(&path).unwrap(), first);

        append(&directory, &second).unwrap();
        assert_eq!(
            sizes(&directory),
            [LOG_FILE_LIMIT_BYTES, LOG_FILE_LIMIT_BYTES]
        );
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), first);
        assert_eq!(fs::read(&path).unwrap(), second);

        // A third file shifts the whole chain back by one, so the oldest file sits at the end.
        append(&directory, &third).unwrap();
        assert_eq!(sizes(&directory), [LOG_FILE_LIMIT_BYTES; 3]);
        assert_eq!(fs::read(&path).unwrap(), third);
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), second);
        assert_eq!(fs::read(backup_path(&path, 2)).unwrap(), first);

        // A fourth file fills the chain: the oldest is discarded, not kept, and the newest bytes
        // that passed the limit are the ones left in front.
        append(&directory, b"tail").unwrap();
        assert_eq!(files(&directory).len(), LOG_BACKUP_FILES + 1);
        assert_eq!(fs::read(&path).unwrap(), b"tail");
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), third);
        assert!(
            sizes(&directory)
                .iter()
                .all(|size| *size <= LOG_FILE_LIMIT_BYTES)
        );
        assert!(
            !files(&directory)
                .iter()
                .any(|file| fs::read(file).unwrap() == first)
        );

        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stderr_log_is_owner_only_even_where_an_earlier_version_was_not() {
        use std::os::unix::fs::PermissionsExt;
        let directory = working_directory("stderr-modes");
        let path = directory.join(LOG_FILE_NAME);
        fs::create_dir_all(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o777)).unwrap();
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        fs::write(backup_path(&path, 1), b"older").unwrap();
        fs::set_permissions(backup_path(&path, 1), fs::Permissions::from_mode(0o666)).unwrap();

        append(&directory, b"new").unwrap();

        let mode = |file: &Path| fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&directory), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&backup_path(&path, 1)), 0o600);

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn stderr_log_never_recreates_a_cleared_canonical_base() {
        let base = working_directory("stderr-cleared-base");
        let directory = base.join("logs");

        assert!(append(&directory, b"lost").is_err());
        drain(Cursor::new(b"lost".to_vec()), &directory);

        assert!(!base.exists());
    }

    #[test]
    fn i7_g14_stderr_drain_bounds_a_flood_and_keeps_its_tail() {
        let directory = working_directory("stderr-drain");
        let path = directory.join(LOG_FILE_NAME);
        let mut flood = b"head".to_vec();
        flood.extend(std::iter::repeat_n(b'x', 4 * LOG_FILE_LIMIT_BYTES as usize));
        flood.extend(b"tail");

        drain(Cursor::new(flood), &directory);

        assert_eq!(files(&directory).len(), LOG_BACKUP_FILES + 1);
        assert!(
            sizes(&directory)
                .iter()
                .all(|size| *size <= LOG_FILE_LIMIT_BYTES)
        );
        assert!(fs::read(&path).unwrap().ends_with(b"tail"));
        assert!(
            !files(&directory)
                .iter()
                .any(|file| fs::read(file).unwrap().starts_with(b"head"))
        );

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn b4_drain_prefixes_missing_utc_timestamps_without_duplicating_existing_ones() {
        let directory = working_directory("stderr-timestamps");
        let path = directory.join(LOG_FILE_NAME);
        let input = b"plain line\nthis single line is well over twenty five bytes long\n2026-12-04T06:00:00.123Z already timestamped\npartial";

        drain(Cursor::new(input.to_vec()), &directory);

        let contents = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 4, "{contents}");
        assert!(
            has_utc_timestamp_prefix(lines[0].as_bytes()),
            "{}",
            lines[0]
        );
        assert!(lines[0].ends_with(" plain line"), "{}", lines[0]);
        assert!(
            has_utc_timestamp_prefix(lines[1].as_bytes()),
            "{}",
            lines[1]
        );
        assert!(
            lines[1].ends_with(" this single line is well over twenty five bytes long"),
            "{}",
            lines[1]
        );
        assert_eq!(lines[2], "2026-12-04T06:00:00.123Z already timestamped");
        assert!(
            has_utc_timestamp_prefix(lines[3].as_bytes()),
            "{}",
            lines[3]
        );
        assert!(lines[3].ends_with(" partial"), "{}", lines[3]);

        fs::remove_dir_all(directory).unwrap();
    }
}
