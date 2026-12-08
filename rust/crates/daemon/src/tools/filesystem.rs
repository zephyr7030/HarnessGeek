//! `filesystem` inspect, read, write and manage: paths through the kernel, `content://` targets
//! through the platform `content` command.

use super::Tools;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use contract::{
    DataEncoding, ErrorCode, FileEntry, FileTarget, FileTargetType, FileType,
    FilesystemInspectInput, FilesystemInspectResult, FilesystemManageInput, FilesystemManageResult,
    FilesystemReadInput, FilesystemReadResult, FilesystemWriteInput, FilesystemWriteResult,
    ManageOperation, Replacement, True,
};
use domain::DomainError;
use rustix::{
    fs::{CWD, RenameFlags, XattrFlags, fchmod, fchown, fsetxattr, getxattr, renameat_with},
    io::Errno,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// A read's result must fit one link frame with its envelope.
const READ_BUDGET: usize = crate::tools::FRAME_LIMIT - 1_024;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub(super) fn inspect(input: FilesystemInspectInput) -> Result<Value, DomainError> {
    if !(1..=5_000).contains(&input.max_entries)
        || !(1..=16).contains(&input.max_depth)
        || (!input.recursive && input.max_depth != 1)
    {
        return Err(DomainError::invalid(
            "filesystem.inspect input is out of bounds",
        ));
    }
    let result = if input.target.target_type == FileTargetType::ContentUri {
        crate::content::inspect(input)?
    } else {
        let path = absolute(&input.target)?;
        let metadata = fs::symlink_metadata(&path).map_err(fs_error)?;
        let target_type = file_type(&metadata);
        let (entries, truncated) = if target_type == FileType::Directory {
            let mut entries = Vec::new();
            let mut truncated = false;
            let depth = if input.recursive { input.max_depth } else { 1 };
            list(
                &path,
                Path::new(""),
                depth,
                input.max_entries as usize,
                &mut entries,
                &mut truncated,
            )?;
            (Some(entries), Some(truncated))
        } else {
            (None, None)
        };
        FilesystemInspectResult {
            target: input.target,
            target_type,
            size: regular_size(&metadata),
            modified_at: modified_at(&metadata),
            entries,
            truncated,
        }
    };
    encode(result)
}

/// Lists `relative` under `root` in name order, `depth` levels deep, up to `limit` entries.
fn list(
    root: &Path,
    relative: &Path,
    depth: u32,
    limit: usize,
    output: &mut Vec<FileEntry>,
    truncated: &mut bool,
) -> Result<(), DomainError> {
    let mut children = fs::read_dir(root.join(relative))
        .map_err(fs_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(fs_error)?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        if output.len() == limit {
            *truncated = true;
            return Ok(());
        }
        let child_relative = relative.join(child.file_name());
        let metadata = fs::symlink_metadata(child.path()).map_err(fs_error)?;
        let entry_type = file_type(&metadata);
        output.push(FileEntry {
            name: child_relative.to_string_lossy().into_owned(),
            entry_type,
            size: regular_size(&metadata),
            modified_at: modified_at(&metadata),
        });
        if depth > 1 && entry_type == FileType::Directory {
            list(root, &child_relative, depth - 1, limit, output, truncated)?;
            if *truncated {
                return Ok(());
            }
        }
    }
    Ok(())
}

pub(super) fn read(tools: &Tools, input: FilesystemReadInput) -> Result<Value, DomainError> {
    if !(1..=1_048_576).contains(&input.max_bytes) {
        return Err(DomainError::invalid(
            "filesystem.read input is out of bounds",
        ));
    }
    let (mut file, total_size) = if input.target.target_type == FileTargetType::ContentUri {
        let file = crate::content::open(&input.target, &tools.base)?;
        let size = file.metadata().map_err(fs_error)?.len();
        (file, Some(size))
    } else {
        let file = File::open(absolute(&input.target)?).map_err(fs_error)?;
        let metadata = file.metadata().map_err(fs_error)?;
        if metadata.is_dir() {
            return Err(DomainError::invalid(
                "filesystem.read source is a directory",
            ));
        }
        (file, regular_size(&metadata))
    };
    if file.seek(SeekFrom::Start(input.offset)).is_err() {
        std::io::copy(&mut (&mut file).take(input.offset), &mut std::io::sink())
            .map_err(fs_error)?;
    }
    let inline_limit = match input.encoding {
        DataEncoding::Utf8 => READ_BUDGET,
        DataEncoding::Base64 => READ_BUDGET / 4 * 3,
    };
    let capacity = (input.max_bytes as usize).min(inline_limit);
    let mut selected = Vec::with_capacity(capacity + 1);
    file.take(capacity as u64 + 1)
        .read_to_end(&mut selected)
        .map_err(fs_error)?;
    let observed = selected.len();
    selected.truncate(capacity);
    let (data, size) = match input.encoding {
        DataEncoding::Base64 => (BASE64.encode(&selected), selected.len()),
        DataEncoding::Utf8 => {
            let text = match std::str::from_utf8(&selected) {
                Ok(text) => text,
                // A character cut at the end of the page starts the next one.
                Err(error) if error.error_len().is_none() && observed > capacity => {
                    std::str::from_utf8(&selected[..error.valid_up_to()]).unwrap_or_default()
                }
                Err(_) => {
                    return Err(DomainError::invalid(
                        "filesystem.read requires UTF-8 at the requested offset; use base64 for arbitrary bytes",
                    ));
                }
            };
            let page = json_string_prefix(text, capacity, READ_BUDGET);
            (page.to_owned(), page.len())
        }
    };
    if size == 0 && observed != 0 {
        return Err(DomainError::invalid(
            "filesystem.read max_bytes is too small for the next UTF-8 character",
        ));
    }
    let end = input.offset + size as u64;
    let truncated = size < observed || total_size.is_some_and(|total| end < total);
    let next_offset = (truncated && size != 0).then_some(end);
    encode(FilesystemReadResult {
        data,
        returned_bytes: size as u64,
        total_size,
        truncated: next_offset.is_some(),
        next_offset,
        sha256: (input.offset == 0 && !truncated).then(|| sha256(&selected[..size])),
    })
}

/// The longest prefix of `text` within `byte_limit` bytes whose JSON string form fits `budget`.
fn json_string_prefix(text: &str, byte_limit: usize, budget: usize) -> &str {
    let mut used = 0;
    let mut end = 0;
    for ch in text.chars() {
        used += match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if used > budget || end + ch.len_utf8() > byte_limit {
            break;
        }
        end += ch.len_utf8();
    }
    &text[..end]
}

pub(super) fn write(input: FilesystemWriteInput) -> Result<Value, DomainError> {
    let (target, bytes, create) = match input {
        FilesystemWriteInput::Create {
            target,
            content,
            encoding,
        } => (target, decode(&content, encoding)?, true),
        FilesystemWriteInput::Replace {
            target,
            content,
            encoding,
        } => (target, decode(&content, encoding)?, false),
        FilesystemWriteInput::Edit {
            target,
            replacements,
        } => {
            let original = fs::read_to_string(mutable(&target)?).map_err(fs_error)?;
            let edited = replace(&original, &replacements)?;
            (target, edited.into_bytes(), false)
        }
    };
    let path = mutable(&target)?;
    write_atomically(&path, &bytes, create)?;
    if fs::read(&path).map_err(fs_error)? != bytes {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "filesystem.write postcondition failed",
        ));
    }
    encode(FilesystemWriteResult {
        bytes_written: bytes.len() as u64,
        sha256: Some(sha256(&bytes)),
    })
}

fn decode(content: &str, encoding: DataEncoding) -> Result<Vec<u8>, DomainError> {
    match encoding {
        DataEncoding::Utf8 => Ok(content.as_bytes().to_vec()),
        DataEncoding::Base64 => BASE64
            .decode(content)
            .map_err(|_| DomainError::invalid("filesystem content is not canonical base64")),
    }
}

/// Applies each replacement once; every `old` must occur exactly once and none may overlap.
fn replace(original: &str, replacements: &[Replacement]) -> Result<String, DomainError> {
    if replacements.is_empty() || replacements.len() > 100 {
        return Err(DomainError::invalid("edit replacement count is invalid"));
    }
    let mut matches = Vec::with_capacity(replacements.len());
    for replacement in replacements {
        if replacement.old.is_empty() {
            return Err(DomainError::invalid("edit match must not be empty"));
        }
        let mut found = original.match_indices(&replacement.old);
        let (Some((start, _)), None) = (found.next(), found.next()) else {
            return Err(DomainError::invalid(
                "edit match must occur exactly once in original content",
            ));
        };
        matches.push((
            start,
            start + replacement.old.len(),
            replacement.new.as_str(),
        ));
    }
    matches.sort_by_key(|found| found.0);
    if matches.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(DomainError::invalid("edit replacements overlap"));
    }
    let mut output = String::with_capacity(original.len());
    let mut cursor = 0;
    for (start, end, new) in matches {
        output.push_str(&original[cursor..start]);
        output.push_str(new);
        cursor = end;
    }
    output.push_str(&original[cursor..]);
    Ok(output)
}

/// Writes `bytes` to a sibling and renames it over `path`, keeping an existing file's owner,
/// mode and SELinux label. `create` refuses an existing path; otherwise the path must exist.
fn write_atomically(path: &Path, bytes: &[u8], create: bool) -> Result<(), DomainError> {
    let existing = metadata_no_follow(path)?;
    match (&existing, create) {
        (Some(_), true) => {
            return Err(DomainError::new(
                ErrorCode::AlreadyExists,
                "filesystem target already exists",
            ));
        }
        (None, false) => {
            return Err(DomainError::new(
                ErrorCode::NotFound,
                "filesystem target does not exist",
            ));
        }
        (Some(metadata), false) if !metadata.file_type().is_file() => {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "filesystem target is not a regular file",
            ));
        }
        _ => {}
    }
    publish(&mut &bytes[..], path, existing.as_ref())
}

/// Copies `input` into a new sibling of `destination` and publishes it there: exclusively when
/// nothing is there, over `existing` otherwise, which lends it its owner, mode and label.
fn publish(
    input: &mut impl Read,
    destination: &Path,
    existing: Option<&fs::Metadata>,
) -> Result<(), DomainError> {
    let parent = existing_parent(destination)?;
    let temporary = sibling(destination)?;
    let outcome = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(fs_error)?;
        std::io::copy(input, &mut output).map_err(fs_error)?;
        if let Some(metadata) = existing {
            fchown(
                &output,
                Some(rustix::fs::Uid::from_raw(metadata.uid())),
                Some(rustix::fs::Gid::from_raw(metadata.gid())),
            )
            .map_err(errno)?;
            fchmod(
                &output,
                rustix::fs::Mode::from_raw_mode(metadata.mode() & 0o7777),
            )
            .map_err(errno)?;
            copy_label(destination, &output)?;
        }
        output.sync_all().map_err(fs_error)?;
        drop(output);
        if existing.is_some() {
            fs::rename(&temporary, destination).map_err(fs_error)?;
        } else {
            rename_new(&temporary, destination)?;
        }
        sync(&parent)
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

fn copy_label(source: &Path, target: &File) -> Result<(), DomainError> {
    let mut value = vec![0_u8; 4_096];
    let length = match getxattr(source, "security.selinux", &mut value) {
        Ok(length) => length,
        Err(Errno::NODATA | Errno::NOTSUP) => return Ok(()),
        Err(error) => return Err(errno(error)),
    };
    value.truncate(length);
    match fsetxattr(target, "security.selinux", &value, XattrFlags::empty()) {
        // A filesystem that cannot store a label — shared storage is the one on this device —
        // has none to set: the file carries the mount's own label like every other file there.
        Ok(()) | Err(Errno::NOTSUP) => Ok(()),
        Err(error) => Err(errno(error)),
    }
}

pub(super) fn manage(input: FilesystemManageInput) -> Result<Value, DomainError> {
    let result = |operation, target, source, destination| FilesystemManageResult {
        operation,
        completed: True,
        target,
        source,
        destination,
    };
    encode(match input {
        FilesystemManageInput::Mkdir { target, parents } => {
            let path = absolute(&target)?;
            if parents {
                fs::create_dir_all(&path).map_err(fs_error)?;
            } else {
                fs::create_dir(&path).map_err(fs_error)?;
            }
            if !path.is_dir() {
                return Err(postcondition());
            }
            sync_parent(&path)?;
            result(ManageOperation::Mkdir, Some(target), None, None)
        }
        FilesystemManageInput::Copy {
            source,
            destination,
            recursive,
            overwrite,
        } => {
            let (from, to) = pair(&source, &destination)?;
            copy(&from, &to, recursive, overwrite)?;
            if metadata_no_follow(&to)?.is_none() {
                return Err(postcondition());
            }
            result(ManageOperation::Copy, None, Some(source), Some(destination))
        }
        FilesystemManageInput::Move {
            source,
            destination,
            recursive,
            overwrite,
        } => {
            let (from, to) = pair(&source, &destination)?;
            if fs::symlink_metadata(&from).map_err(fs_error)?.is_dir() && !recursive {
                return Err(DomainError::new(
                    ErrorCode::NotEmpty,
                    "recursive move is required for a directory",
                ));
            }
            rename(&from, &to, overwrite)?;
            if metadata_no_follow(&from)?.is_some() || metadata_no_follow(&to)?.is_none() {
                return Err(postcondition());
            }
            result(ManageOperation::Move, None, Some(source), Some(destination))
        }
        FilesystemManageInput::Delete { target, recursive } => {
            let path = absolute(&target)?;
            remove(&path, recursive)?;
            sync_parent(&path)?;
            if fs::symlink_metadata(&path).is_ok() {
                return Err(postcondition());
            }
            result(ManageOperation::Delete, Some(target), None, None)
        }
    })
}

fn pair(source: &FileTarget, destination: &FileTarget) -> Result<(PathBuf, PathBuf), DomainError> {
    let (from, to) = (absolute(source)?, absolute(destination)?);
    if to.starts_with(&from) {
        return Err(DomainError::invalid(
            "filesystem destination cannot be the source or its descendant",
        ));
    }
    Ok((from, to))
}

/// Refuses an existing destination unless `overwrite`, and never replaces a directory with a
/// non-directory.
fn replaceable(
    source: &Path,
    destination: &Path,
    overwrite: bool,
) -> Result<Option<fs::Metadata>, DomainError> {
    let existing = metadata_no_follow(destination)?;
    if existing.is_some() && !overwrite {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "filesystem destination already exists",
        ));
    }
    if existing.as_ref().is_some_and(fs::Metadata::is_dir)
        && !fs::symlink_metadata(source).map_err(fs_error)?.is_dir()
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "filesystem replacement cannot implicitly remove a directory",
        ));
    }
    Ok(existing)
}

fn copy(
    source: &Path,
    destination: &Path,
    recursive: bool,
    overwrite: bool,
) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(source).map_err(fs_error)?;
    let existing = replaceable(source, destination, overwrite)?;
    if metadata.is_file() {
        if existing
            .as_ref()
            .is_some_and(|existing| !existing.is_file())
        {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "filesystem file publication cannot replace a non-file",
            ));
        }
        publish(
            &mut File::open(source).map_err(fs_error)?,
            destination,
            existing.as_ref(),
        )?;
    } else if metadata.file_type().is_symlink() || metadata.is_dir() {
        if metadata.is_dir() && !recursive {
            return Err(DomainError::new(
                ErrorCode::NotEmpty,
                "recursive copy is required for a directory",
            ));
        }
        let publication = sibling(destination)?;
        let copied = copy_tree(source, &publication)
            .and_then(|()| rename(&publication, destination, overwrite));
        if copied.is_err() {
            let _ = remove(&publication, true);
        }
        copied?;
    } else {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "special filesystem entry cannot be copied",
        ));
    }
    sync_parent(destination)
}

/// Copies `source` — a link, file or directory tree — to the new path `destination`.
fn copy_tree(source: &Path, destination: &Path) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(source).map_err(fs_error)?;
    if metadata.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(source).map_err(fs_error)?, destination)
            .map_err(fs_error)
    } else if metadata.is_dir() {
        fs::create_dir(destination).map_err(fs_error)?;
        let mut children = fs::read_dir(source)
            .map_err(fs_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(fs_error)?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            copy_tree(&child.path(), &destination.join(child.file_name()))?;
        }
        sync(destination)
    } else if metadata.is_file() {
        fs::copy(source, destination).map_err(fs_error)?;
        File::open(destination)
            .and_then(|file| file.sync_all())
            .map_err(fs_error)
    } else {
        Err(DomainError::new(
            ErrorCode::Unsupported,
            "special filesystem entry cannot be copied",
        ))
    }
}

fn remove(path: &Path, recursive: bool) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(path).map_err(fs_error)?;
    if !metadata.is_dir() {
        return fs::remove_file(path).map_err(fs_error);
    }
    if recursive {
        return fs::remove_dir_all(path).map_err(fs_error);
    }
    fs::remove_dir(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::DirectoryNotEmpty => {
            DomainError::new(ErrorCode::NotEmpty, "filesystem directory is not empty")
        }
        _ => fs_error(error),
    })
}

/// Renames `temporary` to `destination`, which must not exist.
fn rename_new(temporary: &Path, destination: &Path) -> Result<(), DomainError> {
    renameat_with(CWD, temporary, CWD, destination, RenameFlags::NOREPLACE).map_err(|error| {
        match error {
            Errno::XDEV | Errno::NOTSUP | Errno::NOSYS => DomainError::new(
                ErrorCode::Unsupported,
                "filesystem destination does not support exclusive publication",
            ),
            Errno::EXIST => DomainError::new(
                ErrorCode::AlreadyExists,
                "filesystem destination already exists",
            ),
            error => errno(error),
        }
    })
}

/// Moves `source` to `destination` in one step. An existing destination is exchanged with the
/// source and removed afterwards; if it changed in between, the exchange is undone.
fn rename(source: &Path, destination: &Path, overwrite: bool) -> Result<(), DomainError> {
    let Some(expected) = replaceable(source, destination, overwrite)? else {
        rename_new(source, destination)?;
        return sync_parent(source).and_then(|()| sync_parent(destination));
    };
    renameat_with(CWD, source, CWD, destination, RenameFlags::EXCHANGE).map_err(
        |error| match error {
            Errno::XDEV => DomainError::new(
                ErrorCode::Unsupported,
                "filesystem source and destination are on different filesystems",
            ),
            // FUSE — shared storage is the one on this device — answers an exchange with EINVAL.
            Errno::NOTSUP | Errno::NOSYS | Errno::INVAL => DomainError::new(
                ErrorCode::Unsupported,
                "filesystem destination does not support atomic publication",
            ),
            error => errno(error),
        },
    )?;
    let undo = || renameat_with(CWD, source, CWD, destination, RenameFlags::EXCHANGE);
    let displaced = fs::symlink_metadata(source);
    if !matches!(&displaced, Ok(found) if (found.dev(), found.ino()) == (expected.dev(), expected.ino()))
    {
        return Err(DomainError::new(
            ErrorCode::IoError,
            if undo().is_ok() {
                "filesystem destination changed before publication"
            } else {
                "filesystem replacement identity check and rollback failed"
            },
        ));
    }
    if let Err(error) = remove(source, true) {
        return Err(if undo().is_ok() {
            error
        } else {
            DomainError::new(
                ErrorCode::IoError,
                "filesystem replacement cleanup and rollback failed",
            )
        });
    }
    sync_parent(source).and_then(|()| sync_parent(destination))
}

fn absolute(target: &FileTarget) -> Result<PathBuf, DomainError> {
    if target.target_type != FileTargetType::Path {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "a content URI can only be inspected or read",
        ));
    }
    let value = target.value.as_str();
    if value.is_empty() || value.contains('\0') {
        return Err(DomainError::invalid("path is empty or contains NUL"));
    }
    if !value.starts_with('/') || value.len() > 4_096 {
        return Err(DomainError::invalid("path must be a bounded absolute path"));
    }
    let mut normalized = PathBuf::from("/");
    for component in Path::new(value).components() {
        match component {
            Component::Normal(name) => normalized.push(name),
            Component::RootDir => {}
            _ => return Err(DomainError::invalid("path contains an invalid component")),
        }
    }
    Ok(normalized)
}

/// A path whose content may be replaced: not under the kernel's virtual filesystems.
fn mutable(target: &FileTarget) -> Result<PathBuf, DomainError> {
    let path = absolute(target)?;
    if path.starts_with("/proc") || path.starts_with("/sys") {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "virtual filesystem mutation has no atomic regular-file semantics",
        ));
    }
    Ok(path)
}

fn metadata_no_follow(path: &Path) -> Result<Option<fs::Metadata>, DomainError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(fs_error(error)),
    }
}

fn existing_parent(path: &Path) -> Result<PathBuf, DomainError> {
    let parent = path
        .parent()
        .ok_or_else(|| DomainError::invalid("filesystem target has no parent"))?;
    if !parent.is_dir() {
        return Err(DomainError::new(
            ErrorCode::NotFound,
            "filesystem parent does not exist",
        ));
    }
    Ok(parent.to_path_buf())
}

fn sibling(path: &Path) -> Result<PathBuf, DomainError> {
    let name = path
        .file_name()
        .ok_or_else(|| DomainError::invalid("filesystem target has no name"))?
        .to_string_lossy();
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    Ok(existing_parent(path)?.join(format!(
        ".{name}.harnessgeek-{}-{sequence}.tmp",
        std::process::id()
    )))
}

fn file_type(metadata: &fs::Metadata) -> FileType {
    let kind = metadata.file_type();
    if kind.is_symlink() {
        FileType::Symlink
    } else if kind.is_file() {
        FileType::File
    } else if kind.is_dir() {
        FileType::Directory
    } else {
        FileType::Other
    }
}

fn regular_size(metadata: &fs::Metadata) -> Option<u64> {
    metadata.file_type().is_file().then_some(metadata.len())
}

fn modified_at(metadata: &fs::Metadata) -> Option<String> {
    let time: chrono::DateTime<chrono::Utc> = metadata.modified().ok()?.into();
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sync_parent(path: &Path) -> Result<(), DomainError> {
    path.parent().map_or(Ok(()), sync)
}

fn sync(directory: &Path) -> Result<(), DomainError> {
    File::open(directory)
        .and_then(|directory| directory.sync_all())
        .map_err(fs_error)
}

fn encode(value: impl serde::Serialize) -> Result<Value, DomainError> {
    serde_json::to_value(value).map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "filesystem result encoding failed",
        )
    })
}

fn postcondition() -> DomainError {
    DomainError::new(
        ErrorCode::IoError,
        "filesystem operation postcondition was not established",
    )
}

fn errno(error: Errno) -> DomainError {
    fs_error(error.into())
}

fn fs_error(error: std::io::Error) -> DomainError {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        std::io::ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
        std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        std::io::ErrorKind::DirectoryNotEmpty => ErrorCode::NotEmpty,
        _ => ErrorCode::IoError,
    };
    DomainError::new(code, "filesystem operation failed")
}
