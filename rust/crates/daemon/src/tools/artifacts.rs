//! Files a tool result names by reference, such as screenshots: `dbref:<kind>:<id>`, kept under the
//! data root's `tmp/artifacts/` for a day, at most `MAX_COUNT` of them and `MAX_BYTES` in all.

use contract::ErrorCode;
use domain::DomainError;
use std::{
    fs,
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
pub(crate) fn publish(
    base: &Path,
    kind: &str,
    extension: &str,
    bytes: &[u8],
) -> Result<String, DomainError> {
    let directory = directory(base);
    fs::create_dir_all(&directory).map_err(io)?;
    prune(&directory, bytes.len() as u64);
    let id = uuid::Uuid::new_v4().hyphenated().to_string();
    let path = directory.join(format!("{kind}-{id}.{extension}"));
    let temporary = directory.join(format!(".{kind}-{id}.part"));
    fs::write(&temporary, bytes)
        .and_then(|()| fs::rename(&temporary, &path))
        .map_err(|error| {
            let _ = fs::remove_file(&temporary);
            io(error)
        })?;
    Ok(format!("dbref:{kind}:{id}"))
}

/// The bytes of `reference` and its MIME type, while it has not expired.
pub(crate) fn read(base: &Path, reference: &str) -> Result<(Vec<u8>, &'static str), DomainError> {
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
pub(crate) fn find(base: &Path, reference: &str) -> Result<PathBuf, DomainError> {
    let missing = || DomainError::new(ErrorCode::NotFound, "artifact is unknown or expired");
    let (kind, id) = reference
        .strip_prefix("dbref:")
        .and_then(|rest| rest.split_once(':'))
        .filter(|(kind, id)| {
            kind.bytes().all(|byte| byte.is_ascii_lowercase()) && uuid::Uuid::parse_str(id).is_ok()
        })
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
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age >= TTL)
}

/// Removes expired artifacts, then the oldest until `incoming` more bytes fit the bounds.
fn prune(directory: &Path, incoming: u64) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut kept = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if expired(&path) {
            let _ = fs::remove_file(&path);
        } else if let Ok(metadata) = entry.metadata() {
            kept.push((
                metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                metadata.len(),
                path,
            ));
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

fn io(error: std::io::Error) -> DomainError {
    DomainError::os(ErrorCode::IoError, "artifact storage failed", &error)
}
