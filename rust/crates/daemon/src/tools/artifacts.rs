//! Files a tool result names by reference, such as screenshots: `dbref:<kind>:<id>`, kept under the
//! data root's `tmp/artifacts/` for a day, at most `MAX_COUNT` of them and `MAX_BYTES` in all.

use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::id::UuidV4;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const TTL: Duration = Duration::from_secs(86_400);
const MAX_COUNT: usize = 1_024;
const MAX_BYTES: u64 = 512 << 20;

fn directory(base: &Path) -> PathBuf {
    base.join("tmp/artifacts")
}

/// Stores `bytes` as a new `kind` artifact with file extension `extension`; its reference.
pub(crate) fn publish(base: &Path, kind: &str, extension: &str, bytes: &[u8]) -> Result<String, ToolError> {
    let directory = directory(base);
    fs::create_dir_all(&directory).map_err(io)?;
    prune(&directory, bytes.len() as u64);
    let id = uuid::Uuid::new_v4().hyphenated().to_string();
    let path = directory.join(format!("{kind}-{id}.{extension}"));
    let temporary = directory.join(format!(".{kind}-{id}.part"));
    fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, &path)).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        io(error)
    })?;
    Ok(format!("dbref:{kind}:{id}"))
}

/// The bytes of `reference` and its MIME type, while it has not expired.
pub(crate) fn read(base: &Path, reference: &str) -> Result<(Vec<u8>, &'static str), ToolError> {
    let path = find(base, reference)?;
    let mime = match path.extension().and_then(|extension| extension.to_str()) {
        Some("jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("heic") => "image/heic",
        _ => "application/octet-stream",
    };
    Ok((fs::read(path).map_err(io)?, mime))
}

/// The file `reference` names.
pub(crate) fn find(base: &Path, reference: &str) -> Result<PathBuf, ToolError> {
    let missing = || ToolError::new(ErrorCode::NotFound, "artifact is unknown or expired");
    let (kind, id) = reference
        .strip_prefix("dbref:")
        .and_then(|rest| rest.split_once(':'))
        .filter(|(kind, id)| kind.bytes().all(|byte| byte.is_ascii_lowercase()) && uuid::Uuid::parse_str(id).is_ok())
        .ok_or_else(missing)?;
    let prefix = format!("{kind}-{id}.");
    fs::read_dir(directory(base))
        .map_err(|_| missing())?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .filter(|path| !expired(path))
        .ok_or_else(missing)
}

fn expired(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .is_none_or(|modified| modified.checked_add(TTL).is_some_and(|expiry| expiry <= SystemTime::now()))
}

/// Removes expired artifacts, then the oldest until `incoming` more bytes fit the bounds.
fn prune(directory: &Path, incoming: u64) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut kept = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_artifact_name(name) {
            continue;
        }
        let path = entry.path();
        if expired(&path) {
            let _ = fs::remove_file(&path);
        } else if let Ok(metadata) = entry.metadata() {
            kept.push((metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH), metadata.len(), path));
        }
    }
    kept.sort();
    let mut total = kept.iter().map(|(_, size, _)| size).sum::<u64>() + incoming;
    let mut count = kept.len() + 1;
    for (_, size, path) in kept {
        if count <= MAX_COUNT && total <= MAX_BYTES {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= size;
            count -= 1;
        }
    }
}

fn io(error: std::io::Error) -> ToolError {
    ToolError::os(ErrorCode::IoError, "artifact storage failed", &error)
}

pub(super) fn outputs(base: &Path) -> PathBuf {
    base.join("tmp/outputs")
}

/// Removes the output files and artifacts a day old; when the next one is due.
pub(crate) fn expire_files(base: &Path, now: SystemTime) -> Result<Option<SystemTime>, ToolError> {
    let outputs = expire(base, outputs(base), is_managed_file_name, now)?;
    let artifacts = expire(base, directory(base), is_artifact_name, now)?;
    Ok(outputs.into_iter().chain(artifacts).min())
}

fn expire(
    base: &Path,
    directory: PathBuf,
    managed: fn(&str) -> bool,
    now: SystemTime,
) -> Result<Option<SystemTime>, ToolError> {
    for dir in [base.join("tmp"), directory.clone()] {
        match check_directory(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(output_error(error)),
        }
    }
    let mut next = None;
    for entry in fs::read_dir(&directory).map_err(output_error)? {
        let entry = entry.map_err(output_error)?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(managed) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(output_error(error)),
        }
        let modified = match entry.metadata().and_then(|metadata| metadata.modified()) {
            Ok(modified) => modified,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(output_error(error)),
        };
        let expiry =
            modified.checked_add(TTL).ok_or_else(|| ToolError::invalid("output file expiry is out of bounds"))?;
        if expiry <= now {
            match fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(output_error(error)),
            }
        } else {
            next = Some(next.map_or(expiry, |current: SystemTime| current.min(expiry)));
        }
    }
    Ok(next)
}

fn is_managed_file_name(name: &str) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    name.split_once('.').is_some_and(|(id, extension)| {
        UuidV4::parse(id).is_ok() && matches!(extension, "stdout" | "stderr" | "pcap" | "packet")
    })
}

/// `<kind>-<id>.<extension>`, or `.<kind>-<id>.part` while it is written.
fn is_artifact_name(name: &str) -> bool {
    let name = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".part"))
        .map_or_else(|| name.rsplit_once('.').map(|(stem, _)| stem), Some);
    name.and_then(|name| name.split_once('-')).is_some_and(|(kind, id)| {
        !kind.is_empty() && kind.bytes().all(|byte| byte.is_ascii_lowercase()) && UuidV4::parse(id).is_ok()
    })
}

fn check_directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::other("output directory is not a directory"))
    }
}

fn output_error(error: io::Error) -> ToolError {
    let code = match error.kind() {
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        _ => ErrorCode::IoError,
    };
    ToolError::os(code, "output file I/O failed", &error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifacts_and_output_files_expire_after_a_day() {
        let base = std::env::temp_dir().join(format!("harnessgeek-artifacts-{}", uuid::Uuid::new_v4().simple()));
        let reference = publish(&base, "screenshot", "jpg", b"image").unwrap();
        fs::create_dir_all(outputs(&base)).unwrap();
        let output = outputs(&base).join(format!("{}.stdout", uuid::Uuid::new_v4().hyphenated()));
        fs::write(&output, b"out").unwrap();
        let left = directory(&base).join(".screenshot-8f1e2c3a-1b2c-4d5e-8f90-a1b2c3d4e5f6.part");
        fs::write(&left, b"half").unwrap();
        let foreign = directory(&base).join("notes.txt");
        fs::write(&foreign, b"kept").unwrap();

        let now = SystemTime::now();
        let due = expire_files(&base, now).unwrap().expect("files are due later");
        assert!(due > now && due <= now + TTL);
        assert!(read(&base, &reference).is_ok());

        assert_eq!(expire_files(&base, now + TTL + Duration::from_secs(60)).unwrap(), None);
        assert!(read(&base, &reference).is_err());
        assert!(!output.exists() && !left.exists());
        assert!(foreign.exists(), "a file it did not write is left alone");
        fs::remove_dir_all(base).unwrap();
    }
}
