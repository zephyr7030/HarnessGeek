//! App request dispatch: routes each operation to its owning module without business logic.

use crate::agent::files::list_directory;
use crate::agent::host::{AgentHost, lock};
use crate::agent::images::upload_name;
use crate::agent::settings::Settings;
use crate::agent::message::{FileListCursor, SESSION_IMAGE, SessionImageRequest};
use crate::id::UuidV4;
use crate::tools::error::ToolError;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

impl AgentHost {
    /// One App request. Unknown operations are `None`, for the daemon's own handler.
    pub fn handle(
        self: &Arc<Self>,
        operation: &str,
        payload: &Value,
    ) -> Option<Result<Value, ToolError>> {
        let text = |key: &str| payload[key].as_str().map(str::to_owned);
        let id = || session_id(payload);
        Some(match operation {
            "sessions.list" => self.list(),
            "sessions.create" => self
                .create(text("agent"), text("model"), text("title"))
                .map(|id| json!({"id": id})),
            "sessions.rename" => id().and_then(|id| {
                let title =
                    text("title").ok_or_else(|| ToolError::invalid("title is missing"))?;
                self.rename(&id, title)
            }),
            // A switch applies from the next turn; a turn waiting for an answer is not over, and
            // its answer would run on the new choice (architecture.md §4.1).
            "sessions.configure" => id().and_then(|id| {
                let model = payload.get("model").map(|value| value.as_str());
                self.configure(&id, payload["agent"].as_str(), model)
            }),
            "sessions.delete" => id().and_then(|id| self.delete(&id)),
            "session.snapshot" => {
                id().and_then(|id| self.snapshot(&id, payload["before_seq"].as_u64()))
            }
            "session.mark_read" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .ok_or_else(|| ToolError::invalid("seq is missing"))?;
                self.mark_read(&id, seq)
            }),
            "session.record" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .ok_or_else(|| ToolError::invalid("seq is missing"))?;
                self.record_for_app(&id, seq)
            }),
            SESSION_IMAGE => serde_json::from_value::<SessionImageRequest>(payload.clone())
                .map_err(|_| ToolError::invalid("image request is invalid"))
                .and_then(|request| self.session_image(request))
                .map(|chunk| json!(chunk)),
            // While a run is active a message is an interjection; if that turn has just ended,
            // it opens the next turn (see spawn_run).
            "chat.send" | "chat.interject" => id().and_then(|id| {
                let message =
                    text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
                let attachments = payload["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|name| {
                        name.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| ToolError::invalid("an attachment name is invalid"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.send(&id, message, attachments)
            }),
            "attachments.begin" => id().and_then(|id| {
                let name = text("name").ok_or_else(|| ToolError::invalid("name is missing"))?;
                self.begin_upload(&id, &name, payload["image"] == true)
            }),
            "attachments.append" => id().and_then(|id| {
                let upload = upload_name(payload)?;
                let offset = payload["offset"]
                    .as_u64()
                    .ok_or_else(|| ToolError::invalid("offset is missing"))?;
                let data = payload["data"]
                    .as_str()
                    .and_then(|data| {
                        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
                            .ok()
                    })
                    .ok_or_else(|| ToolError::invalid("data is not base64"))?;
                self.append_upload(&id, &upload, offset, &data)
            }),
            "attachments.finish" => id().and_then(|id| {
                let upload = upload_name(payload)?;
                self.finish_upload(&id, upload)
            }),
            "chat.stop" => id().and_then(|id| self.stop(&id)),
            "chat.answer" => id().and_then(|id| {
                let message =
                    text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
                self.answer(&id, message, text("call_id"))
            }),
            "chat.retry" => id().and_then(|id| self.resume(&id)),
            "chat.edit" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .filter(|seq| *seq > 0)
                    .ok_or_else(|| ToolError::invalid("seq is missing"))?;
                let message =
                    text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
                self.edit(&id, seq, message)
            }),
            "chat.regenerate" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .ok_or_else(|| ToolError::invalid("seq is missing"))?;
                self.regenerate(&id, seq, text("model"))
            }),
            "sessions.compact" => id().and_then(|id| self.compact(&id)),
            // The defaults come along so the App can show them without defining its own.
            "settings.get" => self.config.settings().map(|settings| {
                let mut defaults = json!(Settings::default());
                defaults["model_thinking_enabled"] =
                    json!(crate::agent::settings::DEFAULT_THINKING_ENABLED);
                json!({"settings": settings, "defaults": defaults})
            }),
            "settings.set" => serde_json::from_value::<Settings>(payload["settings"].clone())
                .map_err(|_| ToolError::invalid("settings are invalid"))
                .and_then(|settings| self.config.save_settings(&settings))
                .map(|()| json!({"saved": true})),
            "providers.get" => self.providers_view(),
            "providers.set" => self.set_providers(payload),
            "providers.models" => self.list_models(payload),
            "agents.list" => Ok(self.agents_view()),
            "storage.usage" => self.storage_usage(),
            "storage.clear" => payload["kind"]
                .as_str()
                .ok_or_else(|| ToolError::invalid("kind is required"))
                .and_then(|kind| self.storage_clear(kind)),
            "skills.list" => self.skills_view(),
            "files.list" => text("path")
                .ok_or_else(|| ToolError::invalid("path is missing"))
                .and_then(|path| {
                    let after =
                        serde_json::from_value::<Option<FileListCursor>>(payload["after"].clone())
                            .map_err(|_| ToolError::invalid("invalid file list cursor"))?;
                    list_directory(Path::new(&path), after)
                }),
            _ => {
                return lock(&self.catalog_writes).handle(
                    &self.base,
                    &self.module_root,
                    operation,
                    payload,
                );
            }
        })
    }
}

fn session_id(payload: &Value) -> Result<UuidV4, ToolError> {
    payload["id"]
        .as_str()
        .and_then(|id| UuidV4::parse(id).ok())
        .ok_or_else(|| ToolError::invalid("session id is missing or invalid"))
}
