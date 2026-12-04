//! Directory listing for the App's file picker (ui.md §2.2).

use contract::{ErrorCode, FileListCursor};
use domain::DomainError;
use serde_json::{Value, json};
use std::path::Path;

/// One page of a folder listing, bounded even when the directory is large.
const LIST_LIMIT: usize = 512;

/// One folder for the App's file picker (ui.md §2.2): folders first, then files, each by name.
/// The daemon runs as root, so the picker sees the same files as the agent.
pub(crate) fn list_directory(
    path: &Path,
    after: Option<FileListCursor>,
) -> Result<Value, DomainError> {
    if !path.is_absolute() {
        return Err(DomainError::invalid("path must be absolute"));
    }
    let read = std::fs::read_dir(path)
        .map_err(|error| DomainError::os(ErrorCode::IoError, "cannot read the folder", &error))?;
    let order = |dir: bool, name: &str| (!dir, name.to_lowercase(), name.to_owned());
    let after = after.map(|cursor| order(cursor.dir, &cursor.name));
    let mut entries = std::collections::BTreeMap::new();
    for entry in read.flatten() {
        // A name that is not UTF-8 cannot be named back to the daemon, so it is not offered.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };

        // Links are followed: a link to a folder opens like a folder.
        let metadata = std::fs::metadata(entry.path()).ok();
        let folder = metadata.as_ref().is_some_and(std::fs::Metadata::is_dir);
        let key = order(folder, &name);
        if after.as_ref().is_some_and(|after| key <= *after) {
            continue;
        }
        let modified_ms = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64);
        let size = (!folder)
            .then(|| metadata.as_ref().map(std::fs::Metadata::len))
            .flatten();
        entries.insert(key, (folder, name, size, modified_ms));
        if entries.len() > LIST_LIMIT + 1 {
            entries.pop_last();
        }
    }
    let more = entries.len() > LIST_LIMIT;
    if more {
        entries.pop_last();
    }
    let next = if more {
        entries
            .last_key_value()
            .map(|(_, (dir, name, _, _))| FileListCursor {
                dir: *dir,
                name: name.clone(),
            })
    } else {
        None
    };
    let entries: Vec<Value> = entries
        .into_values()
        .map(|(folder, name, size, modified_ms)| {
            json!({"name": name, "dir": folder, "size": size, "modified_ms": modified_ms})
        })
        .collect();
    Ok(json!({
        "path": path.to_string_lossy(),
        "parent": path.parent().map(|parent| parent.to_string_lossy().into_owned()),
        "entries": entries,
        "next": next,
    }))
}
