//! Session images, attachment uploads, and blob resolution for model input.

use crate::agent::host::{AgentHost, lock};
use crate::agent::provider::Part;
use crate::agent::store::is_screenshot_blob;
use crate::agent::message::{SessionImageChunk, SessionImageRequest};
use crate::agent::records::RecordBody;
use crate::id::UuidV4;
use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
use serde_json::{Value, json};
use std::path::Path;

/// One attachment's limit (architecture.md §6).
pub(crate) const ATTACHMENT_LIMIT_BYTES: u64 = 20 * 1024 * 1024;
/// Uploaded attachments are named apart from the screenshots in the same folder.
/// An upload the user sent as a file: the model gets its path, whatever its extension.
const UPLOAD_PREFIX: &str = "att-";
/// An upload the user sent as an image (scaled by the App): the model sees it.
const IMAGE_UPLOAD_PREFIX: &str = "img-";

impl AgentHost {
    pub(crate) fn session_image(
        &self,
        request: SessionImageRequest,
    ) -> Result<SessionImageChunk, ToolError> {
        let live = self.open(&request.id)?;
        let transcript = lock(&live.transcript);
        let records = transcript.records();
        let name = records
            .binary_search_by_key(&request.seq, |record| record.seq)
            .ok()
            .and_then(|index| match &records[index].body {
                RecordBody::ToolResult { images, .. } => images
                    .get(request.index)
                    .filter(|name| is_screenshot_blob(name)),
                RecordBody::User { attachments, .. } => attachments
                    .get(request.index)
                    .filter(|name| is_image_upload(name)),
                _ => None,
            })
            .cloned()
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "the record has no such image"))?;
        drop(transcript);
        let (total_bytes, bytes) = self
            .sessions
            .read_image(&request.id, &name, request.offset)?;
        Ok(SessionImageChunk {
            total_bytes,
            data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
        })
    }

    /// Starts an upload into the session's blobs; the name it returns is the attachment's.
    pub(crate) fn begin_upload(
        &self,
        id: &UuidV4,
        name: &str,
        image: bool,
    ) -> Result<Value, ToolError> {
        self.sessions.meta(id)?;
        let blobs = self.sessions.blobs(id);
        std::fs::create_dir_all(&blobs).map_err(|error| {
            ToolError::os(
                ErrorCode::IoError,
                "cannot create the attachment folder",
                &error,
            )
        })?;
        let upload = format!(
            "{}{}-{}",
            if image {
                IMAGE_UPLOAD_PREFIX
            } else {
                UPLOAD_PREFIX
            },
            &uuid::Uuid::new_v4().simple().to_string()[..8],
            safe_file_name(name)
        );
        std::fs::File::create(blobs.join(format!("{upload}.part"))).map_err(|error| {
            ToolError::os(ErrorCode::IoError, "cannot start the upload", &error)
        })?;
        Ok(json!({"upload": upload}))
    }

    /// Appends one chunk; `offset` must be the size so far, which keeps chunks in order.
    pub(crate) fn append_upload(
        &self,
        id: &UuidV4,
        upload: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<Value, ToolError> {
        use std::io::Write;
        let path = self.sessions.blobs(id).join(format!("{upload}.part"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(|error| {
                ToolError::os(ErrorCode::NotFound, "the upload does not exist", &error)
            })?;
        let size = file
            .metadata()
            .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot read the upload", &error))?
            .len();
        if size != offset {
            return Err(ToolError::new(
                ErrorCode::RevisionConflict,
                "the chunk does not continue the upload",
            ));
        }
        if size + data.len() as u64 > ATTACHMENT_LIMIT_BYTES {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(ToolError::invalid("an attachment is limited to 20 MB"));
        }
        file.write_all(data).map_err(|error| {
            ToolError::os(ErrorCode::IoError, "cannot write the upload", &error)
        })?;
        Ok(json!({"size": size + data.len() as u64}))
    }

    pub(crate) fn finish_upload(&self, id: &UuidV4, upload: String) -> Result<Value, ToolError> {
        let blobs = self.sessions.blobs(id);
        std::fs::rename(blobs.join(format!("{upload}.part")), blobs.join(&upload)).map_err(
            |error| ToolError::os(ErrorCode::NotFound, "the upload does not exist", &error),
        )?;
        Ok(json!({"name": upload}))
    }
}

/// A blob as the model gets it: an image it can see, or text standing in for it.
pub(crate) fn resolve_blob(blobs: &Path, vision: bool, name: &str) -> Part {
    // A file picked on the phone reaches the model as its path, which its tools can open.
    if is_device_file(name) {
        return Part::Text(format!("[attached file: {name}]"));
    }
    let path = blobs.join(name);
    // A file the user sent as a file stays a file, whatever its extension.
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|_| !name.starts_with(UPLOAD_PREFIX))
        .map(str::to_ascii_lowercase);
    let media_type = match extension.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None,
    };
    match media_type {
        None => Part::Text(format!("[attached file: {}]", path.display())),
        Some(_) if !vision => Part::Text(format!(
            "[image {} not shown: this model cannot see images]",
            path.display()
        )),
        Some(media_type) => match std::fs::read(&path) {
            Ok(bytes) => Part::Image {
                media_type: media_type.to_owned(),
                data_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &bytes,
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Part::Text(
                if is_image_upload(name) {
                    "[image attachment was cleared]"
                } else {
                    "[screenshot expired or was cleared; observe again if it is needed]"
                }
                .to_owned(),
            ),
            Err(error) => Part::Text(format!("[image could not be read: {error}]")),
        },
    }
}

/// A file name that stays inside the blobs folder; the extension survives so that images are
/// recognised.
fn safe_file_name(name: &str) -> String {
    const LIMIT: usize = 80;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_start_matches('.');
    let skip = safe.chars().count().saturating_sub(LIMIT);
    let kept: String = safe.chars().skip(skip).collect();
    if kept.is_empty() {
        "file".to_owned()
    } else {
        kept
    }
}

/// An attachment the App's file picker named by its full path on the phone, not an upload.
pub(crate) fn is_device_file(name: &str) -> bool {
    Path::new(name).is_absolute()
}

pub(crate) fn is_upload(name: &str) -> bool {
    name.starts_with(UPLOAD_PREFIX) || name.starts_with(IMAGE_UPLOAD_PREFIX)
}

fn is_image_upload(name: &str) -> bool {
    name.starts_with(IMAGE_UPLOAD_PREFIX) && is_upload_name(name)
}

pub(crate) fn is_upload_name(name: &str) -> bool {
    is_upload(name)
        && !name.ends_with(".part")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub(crate) fn upload_name(payload: &Value) -> Result<String, ToolError> {
    payload["upload"]
        .as_str()
        .filter(|name| is_upload_name(name))
        .map(str::to_owned)
        .ok_or_else(|| ToolError::invalid("upload is missing or invalid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_images_and_screenshots_reach_the_model_as_images() {
        let blobs = std::env::temp_dir().join(format!(
            "harnessgeek-blobs-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&blobs).unwrap();
        for name in [
            "att-0123abcd-photo.png",
            "img-0123abcd-photo.png",
            "shot.png",
        ] {
            std::fs::write(blobs.join(name), b"png").unwrap();
        }
        let is_image = |name: &str| matches!(resolve_blob(&blobs, true, name), Part::Image { .. });
        assert!(!is_image("att-0123abcd-photo.png"));
        assert!(is_image("img-0123abcd-photo.png"));
        assert!(is_image("shot.png"));
        assert!(is_upload_name("img-0123abcd-photo.png"));
        std::fs::remove_dir_all(blobs).unwrap();
    }
}
