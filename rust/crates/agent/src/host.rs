//! The agent subsystem as the daemon runs it: sessions, their runs (at most
//! [MAX_RUNNING] at once, the rest queued), turn assembly and the App's operations
//! (architecture.md §4.3, §6). Operations answer at once; results arrive as events.

use crate::catalog::{self, AgentDef, SkillSource};
use crate::catalog_edit::CatalogWrites;
use crate::compact;
use crate::prompt::{self, FixedFacts, TurnFacts};
use crate::provider::{ChatRequest, Message, Part, StreamEvent, ToolCall};
use crate::runner::{
    self, Control, Events, HttpModel, Session, SessionState, TurnOutcome, TurnSetup, user_record,
};
use crate::runner::{BoxFuture, Model, ToolOutput, Tools};
use crate::settings::{ConfigStore, ModelSpec, ProviderConfig, Providers, Settings};
use crate::store::{SessionMeta, SessionStore, TitleOrigin, Transcript, is_screenshot_blob};
use crate::tools::{self, RuntimePort, RuntimeTools, tool_specs};
use contract::{
    ErrorCode, FileListCursor, RecordBody, SESSION_BLOBS_CHANGED, SESSION_IMAGE, SessionImageChunk,
    SessionImageRequest, SessionNotification, SessionNotificationKind, TranscriptRecord,
    TurnEndStatus, UserSource, UuidV4,
};
use domain::DomainError;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

pub const MAX_RUNNING: usize = 4;
/// One attachment's limit (architecture.md §6).
pub(crate) const ATTACHMENT_LIMIT_BYTES: u64 = 20 * 1024 * 1024;
/// Uploaded attachments are named apart from the screenshots in the same folder.
/// An upload the user sent as a file: the model gets its path, whatever its extension.
const UPLOAD_PREFIX: &str = "att-";
/// An upload the user sent as an image (scaled by the App): the model sees it.
const IMAGE_UPLOAD_PREFIX: &str = "img-";
/// The model facts the module ships, generated from models.dev when the module is built.
const MODEL_CATALOG: &str = "catalog/models.json";
/// Sessions kept open while idle; see `open`.
const LIVE_CACHE: usize = 8;
/// How long the App waits for a provider's model list.
const MODEL_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
pub const DEFAULT_AGENT: &str = "geek";
const MISSING_SESSION_AGENT: &str = "the session's agent does not exist";
/// One page of a session snapshot.
const SNAPSHOT_PAGE: usize = 200;
/// A snapshot page's records in bytes, well inside the 4 MiB link frame.
const SNAPSHOT_PAGE_BYTES: usize = 1024 * 1024;
const TOOLKIT: [&str; 13] = [
    "busybox",
    "7zz",
    "rg",
    "jq",
    "curl",
    "sqlite3",
    "aapt2",
    "zipalign",
    "apk-keygen",
    "apktool",
    "smali",
    "baksmali",
    "apksigner",
];

/// Where the App hears about runs. `seq` orders one session's events; global events use the
/// host's own counter.
pub trait EventPort: Send + Sync {
    fn emit(&self, session: Option<&UuidV4>, seq: u64, event: &str, payload: Value);
    fn notify(&self, _notice: SessionNotification) {}
    fn activity_changed(&self) {}
}

/// Device facts the prompt needs, read by the daemon.
pub trait DevicePort: Send + Sync {
    fn fixed(&self) -> DeviceFacts;
    fn turn(&self) -> TurnDeviceFacts;
}

#[derive(Clone, Debug, Default)]
pub struct DeviceFacts {
    pub device: String,
    pub android: String,
    pub root_manager: String,
    pub timezone: String,
}

#[derive(Clone, Debug, Default)]
pub struct TurnDeviceFacts {
    pub time: String,
    pub foreground_app: Option<String>,
    pub battery: Option<String>,
    pub free_data: Option<String>,
    pub network: Option<String>,
}

/// Lock order: `run`, then `transcript`, then `running`. Never take `run` while holding
/// `transcript`.
struct Live {
    transcript: Mutex<Transcript>,
    /// Present while a run is queued or running.
    run: Mutex<Option<Arc<Control>>>,
    running: Mutex<bool>,
}

/// The selected configuration belongs to the admitted turn, including time spent queued.
struct TurnConfig {
    meta: SessionMeta,
    agent: AgentDef,
    settings: Settings,
    model_ref: String,
    provider: ProviderConfig,
    spec: ModelSpec,
}

pub struct AgentHost {
    base: PathBuf,
    module_root: PathBuf,
    version: String,
    sessions: SessionStore,
    config: ConfigStore,
    catalog_writes: Mutex<CatalogWrites>,
    runtime_port: Arc<dyn RuntimePort>,
    device: Arc<dyn DevicePort>,
    events: Arc<dyn EventPort>,
    http: reqwest::Client,
    reactor: tokio::runtime::Runtime,
    slots: Arc<tokio::sync::Semaphore>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    global_seq: AtomicU64,
    title_requests: AtomicUsize,
}

impl AgentHost {
    pub fn new(
        base: &Path,
        module_root: &Path,
        version: &str,
        runtime_port: Arc<dyn RuntimePort>,
        device: Arc<dyn DevicePort>,
        events: Arc<dyn EventPort>,
    ) -> Result<Arc<Self>, DomainError> {
        if let Err(error) = CatalogWrites::discard_interrupted_import(base) {
            eprintln!("harnessgeekd: cannot clear an interrupted skill import: {error}");
        }
        let reactor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("harnessgeek-agent")
            .enable_all()
            .build()
            .map_err(|error| {
                DomainError::os(
                    ErrorCode::InternalError,
                    "cannot start the agent reactor",
                    &error,
                )
            })?;
        let http = crate::provider::http_client().map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "cannot build the HTTP client")
        })?;
        Ok(Arc::new(Self {
            base: base.to_path_buf(),
            module_root: module_root.to_path_buf(),
            version: version.to_owned(),
            sessions: SessionStore::new(base),
            config: ConfigStore::new(base),
            catalog_writes: Mutex::default(),
            runtime_port,
            device,
            events,
            http,
            reactor,
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_RUNNING)),
            live: Mutex::default(),
            global_seq: AtomicU64::new(0),
            title_requests: AtomicUsize::new(0),
        }))
    }

    /// Whether a turn is queued or running. A persisted question has no live run.
    pub fn busy(&self) -> bool {
        lock(&self.live)
            .values()
            .any(|live| lock(&live.run).is_some())
    }

    /// Includes detached title generation, which must finish before idle exit.
    pub fn keeps_daemon_active(&self) -> bool {
        self.busy() || self.title_requests.load(Ordering::Acquire) != 0
    }

    /// Appends the active Agent reasons keeping the daemon resident.
    pub fn activity_reasons(&self, reasons: &mut Vec<&'static str>) {
        if self.busy() {
            reasons.push("agent_turn");
        }
        if self.title_requests.load(Ordering::Acquire) != 0 {
            reasons.push("title_generation");
        }
    }

    pub fn permits_notice(&self, notice: &SessionNotification) -> Result<bool, DomainError> {
        if !self.config.settings()?.notifications {
            return Ok(false);
        }
        let live = self.open(&notice.session_id)?;
        if notice.kind == SessionNotificationKind::Question {
            let run = lock(&live.run);
            let transcript = lock(&live.transcript);
            return Ok(run.is_none()
                && matches!(
                    runner::session_state(transcript.records()),
                    SessionState::Waiting { .. }
                ));
        }
        Ok(true)
    }

    /// One App request. Unknown operations are `None`, for the daemon's own handler.
    pub fn handle(
        self: &Arc<Self>,
        operation: &str,
        payload: &Value,
    ) -> Option<Result<Value, DomainError>> {
        let text = |key: &str| payload[key].as_str().map(str::to_owned);
        let id = || session_id(payload);
        Some(match operation {
            "sessions.list" => self.list(),
            "sessions.create" => self
                .create(text("agent"), text("model"), text("title"))
                .map(|id| json!({"id": id})),
            "sessions.rename" => id().and_then(|id| {
                let title =
                    text("title").ok_or_else(|| DomainError::invalid("title is missing"))?;
                self.rename(&id, title)
            }),
            // A switch applies from the next turn; a turn waiting for an answer is not over, and
            // its answer would run on the new choice (architecture.md §4.1).
            "sessions.configure" => id().and_then(|id| {
                let live = self.open(&id)?;
                let run = lock(&live.run);
                if run.is_none()
                    && matches!(
                        runner::session_state(lock(&live.transcript).records()),
                        SessionState::Waiting { .. }
                    )
                {
                    return Err(DomainError::new(
                        ErrorCode::RevisionConflict,
                        "answer or stop the question before switching",
                    ));
                }
                self.update_meta(&id, |meta| {
                    if let Some(agent) = payload["agent"].as_str() {
                        meta.agent = agent.to_owned();
                    }
                    if payload.get("model").is_some() {
                        meta.model = payload["model"].as_str().map(str::to_owned);
                    }
                    if payload.get("thinking").is_some() {
                        meta.thinking = payload["thinking"].as_bool();
                    }
                })
            }),
            "sessions.delete" => id().and_then(|id| self.delete(&id)),
            "session.snapshot" => {
                id().and_then(|id| self.snapshot(&id, payload["before_seq"].as_u64()))
            }
            "session.record" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .ok_or_else(|| DomainError::invalid("seq is missing"))?;
                let live = self.open(&id)?;
                let transcript = lock(&live.transcript);
                transcript
                    .records()
                    .iter()
                    .find(|record| record.seq == seq)
                    .map(|record| json!(record))
                    .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "no record has that seq"))
            }),
            SESSION_IMAGE => serde_json::from_value::<SessionImageRequest>(payload.clone())
                .map_err(|_| DomainError::invalid("image request is invalid"))
                .and_then(|request| self.session_image(request))
                .map(|chunk| json!(chunk)),
            // While a run is active a message is an interjection; if that turn has just ended,
            // it opens the next turn (see spawn_run).
            "chat.send" | "chat.interject" => id().and_then(|id| {
                let message =
                    text("text").ok_or_else(|| DomainError::invalid("text is missing"))?;
                let attachments = payload["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|name| {
                        name.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| DomainError::invalid("an attachment name is invalid"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.send(&id, message, attachments)
            }),
            "attachments.begin" => id().and_then(|id| {
                let name = text("name").ok_or_else(|| DomainError::invalid("name is missing"))?;
                self.begin_upload(&id, &name, payload["image"] == true)
            }),
            "attachments.append" => id().and_then(|id| {
                let upload = upload_name(payload)?;
                let offset = payload["offset"]
                    .as_u64()
                    .ok_or_else(|| DomainError::invalid("offset is missing"))?;
                let data = payload["data"]
                    .as_str()
                    .and_then(|data| {
                        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
                            .ok()
                    })
                    .ok_or_else(|| DomainError::invalid("data is not base64"))?;
                self.append_upload(&id, &upload, offset, &data)
            }),
            "attachments.finish" => id().and_then(|id| {
                let upload = upload_name(payload)?;
                let blobs = self.sessions.blobs(&id);
                std::fs::rename(blobs.join(format!("{upload}.part")), blobs.join(&upload))
                    .map_err(|error| {
                        DomainError::os(ErrorCode::NotFound, "the upload does not exist", &error)
                    })?;
                Ok(json!({"name": upload}))
            }),
            "chat.stop" => id().and_then(|id| self.stop(&id)),
            "chat.answer" => id().and_then(|id| {
                let message =
                    text("text").ok_or_else(|| DomainError::invalid("text is missing"))?;
                self.answer(&id, message, text("call_id"))
            }),
            "chat.retry" => id().and_then(|id| self.resume(&id)),
            "chat.edit" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .filter(|seq| *seq > 0)
                    .ok_or_else(|| DomainError::invalid("seq is missing"))?;
                let message =
                    text("text").ok_or_else(|| DomainError::invalid("text is missing"))?;
                self.edit(&id, seq, message)
            }),
            "chat.regenerate" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .ok_or_else(|| DomainError::invalid("seq is missing"))?;
                self.regenerate(&id, seq, text("model"))
            }),
            "sessions.compact" => id().and_then(|id| self.compact(&id)),
            // The defaults come along so the App can show them without defining its own.
            "settings.get" => self
                .config
                .settings()
                .map(|settings| json!({"settings": settings, "defaults": Settings::default()})),
            "settings.set" => serde_json::from_value::<Settings>(payload["settings"].clone())
                .map_err(|_| DomainError::invalid("settings are invalid"))
                .and_then(|settings| self.config.save_settings(&settings))
                .map(|()| json!({"saved": true})),
            "providers.get" => self.config.providers().map(|providers| masked(&providers)),
            "providers.set" => self.set_providers(payload),
            "providers.models" => self.list_models(payload),
            "agents.list" => Ok(self.agents_view()),
            "storage.usage" => self.storage_usage(),
            "storage.clear" => payload["kind"]
                .as_str()
                .ok_or_else(|| DomainError::invalid("kind is required"))
                .and_then(|kind| self.storage_clear(kind)),
            "skills.list" => self.skills_view(),
            "files.list" => text("path")
                .ok_or_else(|| DomainError::invalid("path is missing"))
                .and_then(|path| {
                    let after =
                        serde_json::from_value::<Option<FileListCursor>>(payload["after"].clone())
                            .map_err(|_| DomainError::invalid("invalid file list cursor"))?;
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

    /// Every session. One that is not open is read without being kept; one that cannot be
    /// read is listed with its reason instead of failing the list.
    fn list(&self) -> Result<Value, DomainError> {
        let mut sessions = Vec::new();
        for (id, meta) in self.sessions.list()? {
            let open = lock(&self.live).get(id.as_str()).cloned();
            let (state, updated_ms, source, error) = match open {
                Some(live) => {
                    let state = self.state_name(&live);
                    let transcript = lock(&live.transcript);
                    let records = transcript.records();
                    (
                        state,
                        records.last().map(|record| record.at_ms),
                        first_source(records),
                        None,
                    )
                }
                None => match self.sessions.read_records(&id) {
                    Ok(records) => (
                        match runner::session_state(&records) {
                            SessionState::Waiting { .. } => "waiting",
                            SessionState::Idle | SessionState::Interrupted { .. } => "idle",
                        },
                        records.last().map(|record| record.at_ms),
                        first_source(&records),
                        None,
                    ),
                    Err(error) => ("idle", None, None, Some(error.reason)),
                },
            };
            let mut session = json!({
                "id": id,
                "title": meta.title,
                "agent": meta.agent,
                "model": meta.model,
                "thinking": meta.thinking,
                "created_ms": meta.created_ms,
                "updated_ms": updated_ms.unwrap_or(meta.created_ms),
                "state": state,
                "source": source,
            });
            if let Some(error) = error {
                session["error"] = json!(error);
            }
            sessions.push(session);
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session["updated_ms"].as_i64()));
        Ok(json!({"sessions": sessions}))
    }

    pub fn create(
        &self,
        agent: Option<String>,
        model: Option<String>,
        title: Option<String>,
    ) -> Result<UuidV4, DomainError> {
        let meta = SessionMeta {
            title_origin: if title.as_ref().is_some_and(|title| !title.is_empty()) {
                TitleOrigin::Manual
            } else {
                TitleOrigin::Default
            },
            title: title.unwrap_or_default(),
            agent: agent.unwrap_or_else(|| DEFAULT_AGENT.to_owned()),
            model,
            thinking: None,
            created_ms: runner::now_ms(),
        };
        let id = self.sessions.create(&meta)?;
        self.sessions_changed();
        Ok(id)
    }

    fn update_meta(
        &self,
        id: &UuidV4,
        change: impl FnOnce(&mut SessionMeta),
    ) -> Result<Value, DomainError> {
        self.sessions.change_meta(id, |meta| {
            change(meta);
            true
        })?;
        self.sessions_changed();
        Ok(json!({"saved": true}))
    }

    fn rename(&self, id: &UuidV4, title: String) -> Result<Value, DomainError> {
        self.update_meta(id, |meta| {
            meta.title = title;
            meta.title_origin = TitleOrigin::Manual;
        })
    }

    fn delete(&self, id: &UuidV4) -> Result<Value, DomainError> {
        let mut live = lock(&self.live);
        {
            let run = live.get(id.as_str()).map(|session| lock(&session.run));
            if run.as_ref().is_some_and(|run| run.is_some()) {
                return Err(DomainError::new(
                    ErrorCode::RevisionConflict,
                    "stop the run before deleting the session",
                ));
            }
            self.sessions.delete(id)?;
        }
        live.remove(id.as_str());
        drop(live);
        self.sessions_changed();
        Ok(json!({"deleted": true}))
    }

    /// What HarnessGeek keeps on the phone, by kind (ui.md §4 运行): screenshots and attachments
    /// in the sessions, the conversations themselves, and the Runtime's own cache, which expires
    /// by itself within a day and is shown only.
    fn storage_usage(&self) -> Result<Value, DomainError> {
        let mut screenshots = Usage::default();
        let mut attachments = Usage::default();
        let mut conversations = Usage::default();
        for (id, _) in self.sessions.list()? {
            let blobs = self.sessions.blobs(&id);
            for (name, size) in files_in(&blobs) {
                if is_upload(&name) {
                    attachments.add(size);
                } else if is_screenshot_blob(&name) {
                    screenshots.add(size);
                }
            }
            let directory = blobs.parent().map(Path::to_path_buf).unwrap_or_default();
            conversations.files += 1;
            conversations.bytes += files_in(&directory).map(|(_, size)| size).sum::<u64>();
        }
        let cache = tree_usage(&self.base.join("artifacts"));
        Ok(json!({
            "screenshots": screenshots,
            "attachments": attachments,
            "conversations": conversations,
            "runtime_cache": cache,
        }))
    }

    /// Holds the run slot through blob deletion. With no live entry, holding the map
    /// prevents a new run from opening the session.
    fn with_idle_session(&self, id: &UuidV4, action: impl FnOnce()) -> bool {
        let sessions = lock(&self.live);
        let run = sessions.get(id.as_str()).map(|session| lock(&session.run));
        if run.as_ref().is_some_and(|run| run.is_some()) {
            return false;
        }
        action();
        true
    }

    /// Runs on daemon startup and during maintenance. A queued or running turn may still
    /// be using its screenshots, so the next sweep handles that session once it is idle.
    pub fn expire_screenshots(&self) -> Result<(), DomainError> {
        let Some(cutoff) = SystemTime::now().checked_sub(self.screenshot_retention()?) else {
            return Ok(());
        };
        let mut removed = false;
        for (id, _) in self.sessions.list()? {
            self.with_idle_session(&id, || {
                if let Err(error) = self.sessions.expire_screenshots(&id, cutoff, &mut removed) {
                    eprintln!("harnessgeekd: cannot expire screenshots for {id}: {error}");
                }
            });
        }
        if removed {
            self.emit_global(SESSION_BLOBS_CHANGED, json!({}));
        }
        Ok(())
    }

    pub fn next_screenshot_expiry(&self) -> Result<Option<SystemTime>, DomainError> {
        self.sessions
            .next_screenshot_expiry(self.screenshot_retention()?)
    }

    fn screenshot_retention(&self) -> Result<Duration, DomainError> {
        let days = u64::from(self.config.settings()?.screenshot_retention_days);
        Ok(Duration::from_secs(days * 86_400))
    }

    /// Clears one kind from every session that is not running; a running session keeps its files.
    fn storage_clear(&self, kind: &str) -> Result<Value, DomainError> {
        if !matches!(kind, "screenshots" | "attachments" | "conversations") {
            return Err(DomainError::invalid("unknown storage kind"));
        }
        let mut removed = Usage::default();
        let mut skipped = 0;
        for (id, _) in self.sessions.list()? {
            if kind == "conversations" {
                let directory = self.sessions.blobs(&id);
                let size = directory
                    .parent()
                    .map_or(Usage::default(), tree_usage)
                    .bytes;
                if self.delete(&id).is_ok() {
                    removed.add(size);
                } else {
                    skipped += 1;
                }
                continue;
            }
            if !self.with_idle_session(&id, || {
                let blobs = self.sessions.blobs(&id);
                for (name, size) in files_in(&blobs) {
                    let matches = if kind == "attachments" {
                        is_upload_name(&name)
                    } else {
                        is_screenshot_blob(&name)
                    };
                    if matches && std::fs::remove_file(blobs.join(&name)).is_ok() {
                        removed.add(size);
                    }
                }
            }) {
                skipped += 1;
            }
        }
        if kind != "conversations" && removed.files > 0 {
            self.emit_global(SESSION_BLOBS_CHANGED, json!({}));
        }
        Ok(json!({"removed": removed, "skipped_running": skipped}))
    }

    fn session_image(
        &self,
        request: SessionImageRequest,
    ) -> Result<SessionImageChunk, DomainError> {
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
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "the record has no such image"))?;
        drop(transcript);
        let (total_bytes, bytes) = self
            .sessions
            .read_image(&request.id, &name, request.offset)?;
        Ok(SessionImageChunk {
            total_bytes,
            data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
        })
    }

    fn snapshot(&self, id: &UuidV4, before_seq: Option<u64>) -> Result<Value, DomainError> {
        let meta = self.sessions.meta(id)?;
        let live = self.open(id)?;
        let state = self.state_name(&live);
        let transcript = lock(&live.transcript);
        // Pages hold the records that still count, so a page read later never brings back what
        // a rewind voided; rewinds arriving as events are applied by the App.
        let records = crate::store::effective(transcript.records());
        let end = before_seq.map_or(records.len(), |before| {
            records.partition_point(|record| record.seq < before)
        });
        // A page is bounded in bytes as well as records, so it always fits a link frame; a
        // record too large on its own comes cut, and session.record reads it whole.
        let mut page = Vec::new();
        let mut room = SNAPSHOT_PAGE_BYTES;
        let mut start = end;
        while start > 0 && page.len() < SNAPSHOT_PAGE {
            let mut view = app_view(records[start - 1]);
            let mut size = view.to_string().len() + 1;
            if size > room {
                if !page.is_empty() {
                    break;
                }
                view = shrink_record(view, room);
                size = view.to_string().len() + 1;
            }
            room = room.saturating_sub(size);
            page.push(view);
            start -= 1;
        }
        page.reverse();
        Ok(json!({
            "meta": meta,
            "seq": transcript.next_seq() - 1,
            "state": state,
            "records": page,
            "more": start > 0,
        }))
    }

    /// `session.read`: the latest summary and up to the last 50 records before `before_seq`,
    /// the whole answer within 64 KB (architecture.md §4.7). The newest record always comes
    /// back, cut to fit when it alone is larger, so reading by seq reaches every record.
    fn read_for_model(&self, id: &UuidV4, before_seq: Option<u64>) -> Result<Value, DomainError> {
        const RECORDS: usize = 50;
        const LIMIT_BYTES: usize = 65_536;
        /// A summary is cut to this much, leaving the rest for records.
        const SUMMARY_BYTES: usize = 16_384;
        let meta = self.sessions.meta(id)?;
        let live = self.open(id)?;
        let transcript = lock(&live.transcript);
        let records = crate::store::effective(transcript.records());
        let summary = records.iter().rev().find_map(|record| match &record.body {
            contract::RecordBody::Summary { text, .. } => Some(cut_json_text(text, SUMMARY_BYTES)),
            _ => None,
        });
        let mut answer = json!({
            "title": meta.title,
            "agent": meta.agent,
            "summary": summary,
            "records": [],
        });
        // Each record adds its JSON and a separating comma.
        let mut room = LIMIT_BYTES.saturating_sub(answer.to_string().len());
        let before = before_seq.unwrap_or(u64::MAX);
        let mut chosen = Vec::new();
        for record in records
            .iter()
            .filter(|record| record.seq < before)
            .rev()
            .take(RECORDS)
        {
            let mut value = json!(record);
            let mut size = value.to_string().len() + 1;
            if size > room {
                if !chosen.is_empty() {
                    break;
                }
                value = shrink_record(value, room);
                size = value.to_string().len() + 1;
            }
            room = room.saturating_sub(size);
            chosen.push(value);
        }
        chosen.reverse();
        answer["records"] = json!(chosen);
        Ok(answer)
    }

    fn stop(&self, id: &UuidV4) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let run = lock(&live.run);
        self.sessions.meta(id)?;
        if let Some(control) = run.as_ref() {
            control.stop();
            return Ok(json!({"accepted": true}));
        }
        // A turn waiting for an answer has no run: it ends here.
        let mut transcript = lock(&live.transcript);
        if let SessionState::Waiting { call_id } = runner::session_state(transcript.records()) {
            for body in [
                contract::RecordBody::ToolResult {
                    call_id,
                    outcome: contract::ToolOutcome::Cancelled,
                    output: json!("the user stopped the turn"),
                    images: Vec::new(),
                },
                contract::RecordBody::TurnEnd {
                    status: contract::TurnEndStatus::Stopped,
                    error: None,
                    cause: None,
                },
            ] {
                let record = transcript.append(runner::now_ms(), None, body)?;
                self.emit_record(id, record);
            }
            drop(transcript);
            self.sessions_changed();
            return Ok(json!({"accepted": true}));
        }
        Err(not_running())
    }

    fn send(
        self: &Arc<Self>,
        id: &UuidV4,
        text: String,
        attachments: Vec<String>,
    ) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let blobs = self.sessions.blobs(id);
        for name in &attachments {
            // An upload in the session's blobs, or a file on the phone named by its full path.
            let found = if is_device_file(name) {
                Path::new(name).is_file()
            } else {
                is_upload_name(name) && blobs.join(name).is_file()
            };
            if !found {
                return Err(DomainError::new(
                    ErrorCode::NotFound,
                    "an attachment was not uploaded or no longer exists",
                ));
            }
        }
        if let Some(control) = lock(&live.run).as_ref() {
            if !attachments.is_empty() {
                return Err(DomainError::new(
                    ErrorCode::RevisionConflict,
                    "attachments wait for the turn to end",
                ));
            }
            control.interject(text);
            return Ok(json!({"accepted": true}));
        }
        self.start(
            id,
            contract::RecordBody::User {
                text,
                attachments,
                source: UserSource::User,
                answers_call: None,
            },
        )
    }

    /// Starts an upload into the session's blobs; the name it returns is the attachment's.
    fn begin_upload(&self, id: &UuidV4, name: &str, image: bool) -> Result<Value, DomainError> {
        self.sessions.meta(id)?;
        let blobs = self.sessions.blobs(id);
        std::fs::create_dir_all(&blobs).map_err(|error| {
            DomainError::os(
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
            DomainError::os(ErrorCode::IoError, "cannot start the upload", &error)
        })?;
        Ok(json!({"upload": upload}))
    }

    /// Appends one chunk; `offset` must be the size so far, which keeps chunks in order.
    fn append_upload(
        &self,
        id: &UuidV4,
        upload: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<Value, DomainError> {
        use std::io::Write;
        let path = self.sessions.blobs(id).join(format!("{upload}.part"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(|error| {
                DomainError::os(ErrorCode::NotFound, "the upload does not exist", &error)
            })?;
        let size = file
            .metadata()
            .map_err(|error| DomainError::os(ErrorCode::IoError, "cannot read the upload", &error))?
            .len();
        if size != offset {
            return Err(DomainError::new(
                ErrorCode::RevisionConflict,
                "the chunk does not continue the upload",
            ));
        }
        if size + data.len() as u64 > ATTACHMENT_LIMIT_BYTES {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(DomainError::invalid("an attachment is limited to 20 MB"));
        }
        file.write_all(data).map_err(|error| {
            DomainError::os(ErrorCode::IoError, "cannot write the upload", &error)
        })?;
        Ok(json!({"size": size + data.len() as u64}))
    }

    /// Answers the open question. A `call` names the question answered: an answer sent for a
    /// question that is no longer the open one is refused rather than given to the next.
    fn answer(
        self: &Arc<Self>,
        id: &UuidV4,
        text: String,
        call: Option<String>,
    ) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        {
            let run = lock(&live.run);
            if let Some(call) = &call
                && runner::open_question(lock(&live.transcript).records()).as_ref() != Some(call)
            {
                return Err(DomainError::new(
                    ErrorCode::StaleReference,
                    "that question is no longer open",
                ));
            }
            if let Some(control) = run.as_ref() {
                control.answer(text);
                return Ok(json!({"accepted": true}));
            }
        }
        let answer = runner::answer_record(lock(&live.transcript).records(), text)?;
        self.start(id, answer)
    }

    pub fn start_automation(
        self: &Arc<Self>,
        agent: &str,
        prompt: &str,
    ) -> Result<UuidV4, DomainError> {
        let (agents, _) =
            catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        if !agents.contains_key(agent) {
            return Err(DomainError::new(
                ErrorCode::NotFound,
                "the automation's agent does not exist",
            ));
        }
        let id = self.create(Some(agent.to_owned()), None, None)?;
        self.start(&id, user_record(prompt.to_owned(), UserSource::Automation))?;
        Ok(id)
    }

    /// Appends the record that starts or resumes a turn, then runs it.
    pub fn start(
        self: &Arc<Self>,
        id: &UuidV4,
        record: contract::RecordBody,
    ) -> Result<Value, DomainError> {
        self.begin(id, None, Some(record), None)
    }

    /// Runs the session's turn again from its last complete record (the error's "retry").
    fn resume(self: &Arc<Self>, id: &UuidV4) -> Result<Value, DomainError> {
        self.begin(id, None, None, None)
    }

    /// Edit and resend: voids the user message at `seq` and everything after it, then sends
    /// `text` in its place with the same attachments.
    fn edit(self: &Arc<Self>, id: &UuidV4, seq: u64, text: String) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let attachments = {
            let transcript = lock(&live.transcript);
            match crate::store::effective(transcript.records())
                .into_iter()
                .find(|record| record.seq == seq)
                .map(|record| &record.body)
            {
                Some(contract::RecordBody::User {
                    attachments,
                    source: UserSource::User,
                    ..
                }) => attachments.clone(),
                _ => {
                    return Err(DomainError::new(
                        ErrorCode::NotFound,
                        "no message of the user has that seq",
                    ));
                }
            }
        };
        let record = contract::RecordBody::User {
            text,
            attachments,
            source: UserSource::User,
            answers_call: None,
        };
        self.begin(id, Some(seq - 1), Some(record), None)
    }

    /// Regenerate: voids the turn that produced the reply at `seq` back to the message that
    /// opened it and runs that turn again, with `model` when one is given.
    fn regenerate(
        self: &Arc<Self>,
        id: &UuidV4,
        seq: u64,
        model: Option<String>,
    ) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let opening = {
            let transcript = lock(&live.transcript);
            let records = crate::store::effective(transcript.records());
            if !records.iter().any(|record| {
                record.seq == seq && matches!(record.body, contract::RecordBody::Assistant { .. })
            }) {
                return Err(DomainError::new(
                    ErrorCode::NotFound,
                    "no reply has that seq",
                ));
            }
            records
                .iter()
                .rev()
                .filter(|record| record.seq < seq)
                .find(|record| {
                    matches!(
                        record.body,
                        contract::RecordBody::User {
                            source: UserSource::User | UserSource::Automation | UserSource::Session,
                            ..
                        }
                    )
                })
                .map(|record| record.seq)
                .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "the reply opens no turn"))?
        };
        self.begin(id, Some(opening), None, model)
    }

    /// The one way a run starts: under the run lock, switches to `model`, voids the records
    /// after `rewind_to`, appends `record`, and runs the turn. A new message needs a session
    /// that, once the rewind applies, is not waiting for an answer. Nothing changes unless the
    /// run is accepted.
    fn begin(
        self: &Arc<Self>,
        id: &UuidV4,
        rewind_to: Option<u64>,
        record: Option<contract::RecordBody>,
        model: Option<String>,
    ) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let (control, config) = {
            let mut run = lock(&live.run);
            if run.is_some() {
                return Err(DomainError::new(
                    ErrorCode::RevisionConflict,
                    "a turn is already running; interject instead",
                ));
            }
            // A delete can win after open() returns and before this lock is taken.
            let mut meta = self.sessions.meta(id)?;
            let mut transcript = lock(&live.transcript);
            if let Some(contract::RecordBody::User { source, .. }) = &record
                && *source != UserSource::Answer
            {
                let kept: Vec<TranscriptRecord> = crate::store::effective(transcript.records())
                    .into_iter()
                    .filter(|earlier| rewind_to.is_none_or(|to| earlier.seq <= to))
                    .cloned()
                    .collect();
                if runner::session_state(&kept) != SessionState::Idle {
                    return Err(DomainError::new(
                        ErrorCode::RevisionConflict,
                        "the session is waiting for an answer",
                    ));
                }
            }
            if let Some(model) = &model {
                meta.model = Some(model.clone());
            }
            let config = self.turn_config(meta);
            if let Err(error) = &config
                && error.reason == MISSING_SESSION_AGENT
            {
                return Err(error.clone());
            }
            if let Some(model) = model {
                self.sessions.change_meta(id, |meta| {
                    meta.model = Some(model);
                    true
                })?;
            }
            if let Some(to_seq) = rewind_to {
                let appended = transcript.append(
                    runner::now_ms(),
                    None,
                    contract::RecordBody::Rewind { to_seq },
                )?;
                self.emit_record(id, appended);
            }
            if let Some(record) = record {
                let title = match &record {
                    contract::RecordBody::User { text, source, .. }
                        if *source != UserSource::Answer =>
                    {
                        Some(default_title(text))
                    }
                    _ => None,
                };
                let appended = transcript.append(runner::now_ms(), None, record)?;
                self.emit_record(id, appended);
                // An untitled conversation is named after its first message; the user can rename it.
                if let Some(title) = title {
                    self.sessions.change_meta(id, |meta| {
                        if !meta.title.is_empty() || meta.title_origin != TitleOrigin::Default {
                            return false;
                        }
                        meta.title = title;
                        true
                    })?;
                }
            }
            let control = Arc::new(Control::default());
            *run = Some(Arc::clone(&control));
            (control, config)
        };
        self.spawn_run(id.clone(), live, control, config);
        Ok(json!({"accepted": true}))
    }

    fn spawn_run(
        self: &Arc<Self>,
        id: UuidV4,
        live: Arc<Live>,
        control: Arc<Control>,
        mut config: Result<TurnConfig, DomainError>,
    ) {
        self.sessions_changed();
        let host = Arc::clone(self);
        self.reactor.spawn(async move {
            let permit = Arc::clone(&host.slots).acquire_owned().await;
            *lock(&live.running) = true;
            host.sessions_changed();
            let mut control = control;
            let outcome = loop {
                let outcome = match &config {
                    Ok(config) => host.run(&id, &live, &control, config).await,
                    Err(error) => Err(error.clone()),
                };
                // A turn waiting for an answer is not over: its question must stay unsummarized.
                if control.take_compact_after()
                    && !matches!(outcome, Ok(TurnOutcome::Waiting { .. }))
                    && let Ok(config) = &config
                    && let Err(error) = host.compact_now(&id, &live, &control, config).await
                {
                    host.emit_global("error", json!({"session_id": id, "reason": error.reason}));
                }
                // Messages that arrived after the turn's last look become the next turn,
                // decided under the run lock so that none is lost or refused.
                let mut run = lock(&live.run);
                let (mut messages, answer) = control.take_pending();
                let mut transcript = lock(&live.transcript);
                let mut next = Vec::new();
                // Messages sent while the turn went on to ask are what the user said next: they
                // answer the question rather than being dropped.
                let answer = match (&outcome, answer) {
                    (_, Some(answer)) => Some(answer),
                    (Ok(TurnOutcome::Waiting { .. }), None) if !messages.is_empty() => {
                        Some(std::mem::take(&mut messages).join("\n\n"))
                    }
                    _ => None,
                };
                if let (Ok(TurnOutcome::Waiting { call_id }), Some(text)) = (&outcome, answer) {
                    next.push(contract::RecordBody::User {
                        text,
                        attachments: Vec::new(),
                        source: UserSource::Answer,
                        answers_call: Some(call_id.clone()),
                    });
                    // Other messages join the resumed turn after the answer.
                    next.extend(
                        messages
                            .drain(..)
                            .map(|text| user_record(text, UserSource::Interjection)),
                    );
                } else if outcome.is_ok()
                    && runner::session_state(transcript.records()) == SessionState::Idle
                {
                    next.extend(
                        messages
                            .into_iter()
                            .map(|text| user_record(text, UserSource::User)),
                    );
                }
                if next.is_empty() {
                    if matches!(outcome, Ok(TurnOutcome::Waiting { .. })) {
                        host.events.notify(SessionNotification {
                            session_id: id.clone(),
                            kind: SessionNotificationKind::Question,
                        });
                    }
                    if outcome.is_ok() {
                        *lock(&live.running) = false;
                        *run = None;
                    }
                    break outcome;
                }
                let mut failure = None;
                for body in next {
                    match transcript.append(runner::now_ms(), None, body) {
                        Ok(record) => host.emit_record(&id, record),
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                if let Some(error) = failure {
                    break Err(error);
                }
                if !matches!(outcome, Ok(TurnOutcome::Waiting { .. })) {
                    config = host
                        .sessions
                        .meta(&id)
                        .and_then(|meta| host.turn_config(meta));
                }
                control = Arc::new(Control::default());
                *run = Some(Arc::clone(&control));
            };
            drop(permit);
            if let Err(error) = outcome {
                // A failure outside the turn (configuration, storage) ends it with its reason.
                let mut run = lock(&live.run);
                let mut transcript = lock(&live.transcript);
                if let Ok(record) = transcript.append(
                    runner::now_ms(),
                    None,
                    contract::RecordBody::TurnEnd {
                        status: contract::TurnEndStatus::Failed,
                        error: Some(error.reason.to_owned()),
                        cause: None,
                    },
                ) {
                    host.emit_record(&id, record);
                }
                *lock(&live.running) = false;
                *run = None;
            }
            host.sessions_changed();
        });
    }

    fn turn_config(&self, meta: SessionMeta) -> Result<TurnConfig, DomainError> {
        let settings = self.config.settings()?;
        let providers = self.config.providers()?;
        let (agents, _) =
            catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        let agent = agents
            .get(&meta.agent)
            .cloned()
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, MISSING_SESSION_AGENT))?;
        let model_ref = meta
            .model
            .clone()
            .or_else(|| agent.model.clone())
            .or_else(|| settings.default_model.clone())
            .or_else(|| providers.first())
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "no model is configured"))?;
        let (provider, spec) = providers.resolve(&model_ref).ok_or_else(|| {
            DomainError::new(ErrorCode::NotFound, "the session's model is not configured")
        })?;
        Ok(TurnConfig {
            meta,
            agent,
            settings,
            model_ref,
            provider: provider.clone(),
            spec: spec.clone(),
        })
    }

    async fn run(
        self: &Arc<Self>,
        id: &UuidV4,
        live: &Arc<Live>,
        control: &Control,
        config: &TurnConfig,
    ) -> Result<TurnOutcome, DomainError> {
        let TurnConfig {
            meta,
            agent,
            settings,
            model_ref,
            provider,
            spec,
        } = config;
        let model = self.http_model(provider, spec);
        // Summaries use the session's own model (owner, 2026-12-02); see `summary_model`.
        let summary_model = model.clone();
        let thresholds = compact::Thresholds::new(settings, spec.context_window);
        // Another provider must not receive this one's reasoning: summarize everything before
        // the turn first (architecture.md §4.1).
        if provider_switched(lock(&live.transcript).records(), &provider.name) {
            self.summarize(
                id,
                live,
                &summary_model,
                thresholds.summary_trigger,
                true,
                control,
            )
            .await?;
        }
        let thinking = meta.thinking.or(agent.thinking).unwrap_or(false);
        let skills_roots = self.skill_roots(agent);
        let (skills, _) = catalog::skills(&skills_roots);
        let skills: Vec<catalog::Skill> = skills
            .into_iter()
            .filter(|skill| {
                agent.allows_skill(&skill.name) && !settings.disabled_skills.contains(&skill.name)
            })
            .collect();
        let workspace_rules = agent.workspace.as_ref().and_then(|workspace| {
            std::fs::read_to_string(Path::new(workspace).join("AGENTS.md")).ok()
        });
        let device = self.device.fixed();
        // Only what the module really ships is named: a missing tool sends the model searching.
        let toolkit_dir = self.module_root.join("tools/bin");
        let toolkit: Vec<&str> = TOOLKIT
            .iter()
            .copied()
            .filter(|name| toolkit_dir.join(name).is_file())
            .collect();
        let toolkit_dir = toolkit_dir.display().to_string();
        let system = prompt::system_prompt(
            agent,
            &FixedFacts {
                device: &device.device,
                android: &device.android,
                root_manager: &device.root_manager,
                harnessgeek_version: &self.version,
                timezone: &device.timezone,
                vision: spec.vision,
                toolkit: &toolkit,
                toolkit_dir: &toolkit_dir,
            },
            &skills.iter().collect::<Vec<_>>(),
            workspace_rules.as_deref(),
        );
        let source = turn_source(lock(&live.transcript).records());
        let turn = self.device.turn();
        let tail = prompt::environment_tail(&TurnFacts {
            source,
            time: &turn.time,
            foreground_app: turn.foreground_app.as_deref(),
            battery: turn.battery.as_deref(),
            free_data: turn.free_data.as_deref(),
            network: turn.network.as_deref(),
        });
        let tools: Vec<_> = tool_specs()?
            .into_iter()
            .filter(|spec| agent.allows_tool(&spec.name))
            .collect();
        let setup = TurnSetup {
            system,
            tools,
            thinking: thinking && spec.thinking != crate::settings::ThinkingStyle::None,
            tail,
            model_ref: model_ref.clone(),
            can_ask: source != UserSource::Automation,
            thresholds,
        };
        let blobs = self.sessions.blobs(id);
        let runtime_tools = RuntimeTools {
            port: Arc::clone(&self.runtime_port),
            blobs: blobs.clone(),
            foreground_wait: Duration::from_secs(settings.foreground_wait_seconds),
            workspace: agent.workspace.clone(),
        };
        let tools = TurnTools {
            host: self,
            id,
            control,
            source,
            skills,
            runtime: runtime_tools,
            screen: tokio::sync::Mutex::default(),
        };
        let vision = spec.vision;
        let resolve = move |name: &str| resolve_blob(&blobs, vision, name);
        let events = SessionEvents {
            host: self,
            id,
            live,
        };
        let session = Session {
            id: id.as_str(),
            transcript: &live.transcript,
            resolve: &resolve,
            events: &events,
            control,
        };
        let outcome = runner::run_turn(&session, &setup, &model, &summary_model, &tools).await?;
        if matches!(outcome, TurnOutcome::Completed)
            && meta.title_origin == TitleOrigin::Default
            && let Some(input) = first_title_input(lock(&live.transcript).records())
        {
            self.spawn_title(id.clone(), Arc::clone(live), model, input);
        }
        Ok(outcome)
    }

    fn spawn_title(
        self: &Arc<Self>,
        id: UuidV4,
        live: Arc<Live>,
        mut model: HttpModel,
        input: TitleInput,
    ) {
        self.title_requests.fetch_add(1, Ordering::AcqRel);
        self.events.activity_changed();
        let title_request = PendingTitle(Arc::clone(self));
        self.reactor.spawn(async move {
            let pending = title_request;
            let host = &pending.0;
            model.spec.max_output = model.spec.max_output.min(TITLE_OUTPUT_TOKENS);
            let contents =
                json!({"first_message": input.user, "last_reply": input.answer}).to_string();
            let messages = [Message::User(vec![Part::Text(contents)])];
            let request = ChatRequest {
                session_id: id.as_str(),
                system: TITLE_PROMPT,
                messages: &messages,
                tools: &[],
                thinking: false,
            };
            let mut ignore = |_: StreamEvent<'_>| {};
            let completion = match model.complete(request, &mut ignore).await {
                Ok(completion) => completion,
                Err(error) => {
                    eprintln!(
                        "harnessgeekd: cannot generate session title: {}",
                        error.failure.code()
                    );
                    return;
                }
            };
            let title = trim_title(&completion.text);
            if title.is_empty() {
                eprintln!("harnessgeekd: model returned an empty session title");
                return;
            }
            let transcript = lock(&live.transcript);
            if !crate::store::effective(transcript.records())
                .iter()
                .any(|record| record.seq == input.end_seq)
            {
                return;
            }
            let changed = host.sessions.set_generated_title(&id, title);
            drop(transcript);
            match changed {
                Ok(true) => host.sessions_changed(),
                Ok(false) => {}
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => eprintln!(
                    "harnessgeekd: cannot save generated session title: {}",
                    error.reason
                ),
            }
        });
    }

    fn http_model(
        &self,
        provider: &crate::settings::ProviderConfig,
        spec: &crate::settings::ModelSpec,
    ) -> HttpModel {
        HttpModel {
            client: self.http.clone(),
            protocol: provider.protocol,
            base_url: provider.base_url.clone(),
            api_key: provider.api_key.clone(),
            spec: spec.clone(),
        }
    }

    /// The model that writes summaries: the configured summary model, else the session's.
    /// Not used: the owner decided on 2026-12-02 that summaries use the session's own model and
    /// the App offers no summary model. Kept, with `Settings::summary_model`, to offer it again.
    #[allow(dead_code)]
    fn summary_model(
        &self,
        settings: &Settings,
        providers: &Providers,
        session_model: &HttpModel,
    ) -> HttpModel {
        settings
            .summary_model
            .as_deref()
            .and_then(|reference| providers.resolve(reference))
            .map_or_else(
                || session_model.clone(),
                |(provider, spec)| self.http_model(provider, spec),
            )
    }

    /// A full summary of the session: everything, or everything before the turn that is
    /// starting (`before_turn`), appended as one `summary` record.
    async fn summarize(
        &self,
        id: &UuidV4,
        live: &Live,
        model: &HttpModel,
        part_tokens: u64,
        before_turn: bool,
        control: &Control,
    ) -> Result<(), DomainError> {
        let range = {
            let transcript = lock(&live.transcript);
            let records = transcript.records();
            let effective = crate::store::effective(records);
            let first = effective.first().map(|record| record.seq);
            let before = if before_turn {
                effective
                    .iter()
                    .rposition(|record| {
                        matches!(
                            record.body,
                            contract::RecordBody::User {
                                source: UserSource::User
                                    | UserSource::Automation
                                    | UserSource::Session,
                                ..
                            }
                        )
                    })
                    .and_then(|index| index.checked_sub(1))
                    .map(|index| effective[index].seq)
            } else {
                effective.last().map(|record| record.seq)
            };
            // Nothing new since the summary in effect: there is nothing to summarize.
            let last = before.and_then(|before| compact::summary_end(records, before));
            match (first, last) {
                (Some(first), Some(last)) => Some((first, last, compact::render(records, last))),
                _ => None,
            }
        };
        let Some((first_seq, last_seq, text)) = range else {
            return Ok(());
        };
        let summary = tokio::select! {
            () = control.wait_stop() => return Ok(()),
            result = compact::summarize(model, id.as_str(), &text, part_tokens) => {
                result.map_err(|_| DomainError::new(ErrorCode::IoError, "the summary request failed"))?
            }
        };
        let _run = lock(&live.run);
        if control.stopped() {
            return Ok(());
        }
        let mut transcript = lock(&live.transcript);
        let record = transcript.append(
            runner::now_ms(),
            None,
            contract::RecordBody::Summary {
                text: summary,
                first_seq,
                last_seq,
            },
        )?;
        self.emit_record(id, record);
        Ok(())
    }

    /// The App's manual compaction: a full summary, run like a turn so that messages sent
    /// meanwhile wait for it and then start the next turn.
    fn compact(self: &Arc<Self>, id: &UuidV4) -> Result<Value, DomainError> {
        let live = self.open(id)?;
        let (control, config) = {
            let mut run = lock(&live.run);
            if run.is_some() {
                return Err(DomainError::new(
                    ErrorCode::RevisionConflict,
                    "wait for the turn to end",
                ));
            }
            // The summary would take in the open question, and its answer then pairs with nothing.
            if matches!(
                runner::session_state(lock(&live.transcript).records()),
                SessionState::Waiting { .. }
            ) {
                return Err(DomainError::new(
                    ErrorCode::RevisionConflict,
                    "answer or stop the question first",
                ));
            }
            let config = self.turn_config(self.sessions.meta(id)?)?;
            let control = Arc::new(Control::default());
            *run = Some(Arc::clone(&control));
            *lock(&live.running) = true;
            (control, config)
        };
        self.sessions_changed();
        let host = Arc::clone(self);
        let id = id.clone();
        self.reactor.spawn(async move {
            let done = host.compact_now(&id, &live, &control, &config).await;
            let pending = {
                let mut run = lock(&live.run);
                *lock(&live.running) = false;
                run.take()
                    .map(|control| control.take_pending().0)
                    .unwrap_or_default()
            };
            if let Err(error) = done {
                host.emit_global("error", json!({"session_id": id, "reason": error.reason}));
            }
            host.sessions_changed();
            for text in pending {
                let _ = host.send(&id, text, Vec::new());
            }
        });
        Ok(json!({"accepted": true}))
    }

    async fn compact_now(
        &self,
        id: &UuidV4,
        live: &Live,
        control: &Control,
        config: &TurnConfig,
    ) -> Result<(), DomainError> {
        let model = self.http_model(&config.provider, &config.spec);
        let thresholds = compact::Thresholds::new(&config.settings, config.spec.context_window);
        self.summarize(id, live, &model, thresholds.summary_trigger, false, control)
            .await
    }

    fn skill_roots(&self, agent: &AgentDef) -> Vec<(PathBuf, SkillSource)> {
        let mut roots = Vec::new();
        if let Some(workspace) = &agent.workspace {
            roots.push((
                Path::new(workspace).join(".agents/skills"),
                SkillSource::Workspace,
            ));
        }
        roots.push((self.base.join("skills"), SkillSource::User));
        roots.push((self.module_root.join("skills"), SkillSource::Builtin));
        roots
    }

    fn set_providers(&self, payload: &Value) -> Result<Value, DomainError> {
        let mut incoming = payload["providers"].clone();
        // A provider sent without a key keeps the stored one: the App never reads keys back.
        let stored = self.config.providers()?;
        let mut renames = HashMap::new();
        for provider in incoming.as_array_mut().into_iter().flatten() {
            let renamed_from = provider
                .as_object_mut()
                .and_then(|fields| fields.remove("renamed_from"))
                .and_then(|from| from.as_str().map(str::to_owned));
            let name = provider["name"].as_str().unwrap_or_default().to_owned();
            // A renamed provider keeps the key it had under its old name.
            let stored_as = renamed_from.clone().unwrap_or_else(|| name.clone());
            if let Some(from) = renamed_from.filter(|from| *from != name) {
                renames.insert(from, name);
            }
            if provider.get("api_key").is_none_or(Value::is_null) {
                let key = stored
                    .0
                    .iter()
                    .find(|existing| existing.name == stored_as)
                    .map(|existing| existing.api_key.clone());
                provider["api_key"] = json!(key.unwrap_or_default());
            }
        }
        let providers: Providers = serde_json::from_value(incoming)
            .map_err(|_| DomainError::invalid("providers are invalid"))?;
        self.config.save_providers(&providers)?;
        self.repair_model_references(&providers, &renames)?;
        Ok(json!({"saved": true}))
    }

    /// After the providers change, a `provider/model` reference follows a renamed provider and
    /// is cleared when its model is gone, so the default and every session fall back to the
    /// next choice instead of failing on a name that no longer exists.
    fn repair_model_references(
        &self,
        providers: &Providers,
        renames: &HashMap<String, String>,
    ) -> Result<(), DomainError> {
        let repaired = |reference: &Option<String>| -> Option<String> {
            let (provider, model) = reference.as_deref()?.split_once('/')?;
            let provider = renames.get(provider).map_or(provider, String::as_str);
            let candidate = format!("{provider}/{model}");
            providers.resolve(&candidate).is_some().then_some(candidate)
        };
        let mut settings = self.config.settings()?;
        let default_model = repaired(&settings.default_model);
        let summary_model = repaired(&settings.summary_model);
        if default_model != settings.default_model || summary_model != settings.summary_model {
            settings.default_model = default_model;
            settings.summary_model = summary_model;
            self.config.save_settings(&settings)?;
        }
        for (id, _) in self.sessions.list()? {
            let updated = self.sessions.change_meta(&id, |meta| {
                let model = repaired(&meta.model);
                if model == meta.model {
                    return false;
                }
                meta.model = model;
                true
            });
            match updated {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        self.sessions_changed();
        Ok(())
    }

    /// The models a provider offers, read from its list endpoint with the key given, or else the
    /// one stored for the provider `name`. A failure is answered with its class and message.
    fn list_models(&self, payload: &Value) -> Result<Value, DomainError> {
        let protocol: crate::settings::Protocol =
            serde_json::from_value(payload["protocol"].clone())
                .map_err(|_| DomainError::invalid("protocol is invalid"))?;
        let base_url = payload["base_url"]
            .as_str()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| DomainError::invalid("base_url is required"))?;
        let api_key = match payload["api_key"].as_str().filter(|key| !key.is_empty()) {
            Some(key) => key.to_owned(),
            None => {
                let name = payload["name"].as_str().unwrap_or_default();
                self.config
                    .providers()?
                    .0
                    .into_iter()
                    .find(|provider| provider.name == name)
                    .map(|provider| provider.api_key)
                    .ok_or_else(|| DomainError::invalid("an API key is required"))?
            }
        };
        // The timer is made inside the reactor, which it needs.
        let listed = self.reactor.block_on(async {
            tokio::time::timeout(
                MODEL_LIST_TIMEOUT,
                crate::provider::models::list(&self.http, protocol, base_url.trim(), &api_key),
            )
            .await
        });
        Ok(match listed {
            Ok(Ok(mut models)) => {
                let catalog = std::fs::read(self.module_root.join(MODEL_CATALOG))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                if let Some(catalog) = catalog {
                    crate::provider::models::fill_from_catalog(&mut models, protocol, &catalog);
                }
                for model in &mut models {
                    if let (Some(context), Some(output)) = (model.context_window, model.max_output)
                        && output >= context
                    {
                        model.max_output = None;
                    }
                }
                json!({"models": models})
            }
            Ok(Err(error)) => json!({"models": [], "failure": {
                "cause": error.failure.code(), "message": error.message,
            }}),
            Err(_) => json!({"models": [], "failure": {
                "cause": "timeout", "message": "the provider did not answer in time",
            }}),
        })
    }

    fn agents_view(&self) -> Value {
        let (agents, problems) =
            catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        json!({
            "agents": agents.values().map(|agent| json!({
                "name": agent.name, "description": agent.description, "model": agent.model,
                "thinking": agent.thinking, "builtin": agent.builtin,
            })).collect::<Vec<_>>(),
            "problems": problem_view(&problems),
        })
    }

    fn skills_view(&self) -> Result<Value, DomainError> {
        let settings = self.config.settings()?;
        let (skills, problems) = catalog::skills(&[
            (self.base.join("skills"), SkillSource::User),
            (self.module_root.join("skills"), SkillSource::Builtin),
        ]);
        Ok(json!({
            "skills": skills.iter().map(|skill| json!({
                "name": skill.name, "description": skill.description,
                "builtin": skill.source == SkillSource::Builtin,
                "enabled": !settings.disabled_skills.contains(&skill.name),
            })).collect::<Vec<_>>(),
            "problems": problem_view(&problems),
        }))
    }

    /// The session's live state, loading and recovering its transcript on first use. Beyond
    /// [LIVE_CACHE] open sessions, the ones nothing uses are closed again: no run, and no other
    /// holder, which keeps one writer per transcript.
    fn open(&self, id: &UuidV4) -> Result<Arc<Live>, DomainError> {
        let mut live = lock(&self.live);
        if let Some(session) = live.get(id.as_str()) {
            return Ok(Arc::clone(session));
        }
        if live.len() >= LIVE_CACHE {
            live.retain(|_, session| {
                Arc::strong_count(session) > 1 || lock(&session.run).is_some()
            });
        }
        let mut transcript = self.sessions.open_transcript(id)?;
        runner::recover(&mut transcript)?;
        let session = Arc::new(Live {
            transcript: Mutex::new(transcript),
            run: Mutex::new(None),
            running: Mutex::new(false),
        });
        live.insert(id.as_str().to_owned(), Arc::clone(&session));
        Ok(session)
    }

    /// Takes the run lock before the transcript's, the order every path that starts or ends a
    /// run uses; callers must not hold the transcript.
    fn state_name(&self, live: &Live) -> &'static str {
        let run = lock(&live.run);
        if run.is_some() {
            return if *lock(&live.running) {
                "running"
            } else {
                "queued"
            };
        }
        match runner::session_state(lock(&live.transcript).records()) {
            SessionState::Waiting { .. } => "waiting",
            SessionState::Idle | SessionState::Interrupted { .. } => "idle",
        }
    }

    fn emit_record(&self, id: &UuidV4, record: &TranscriptRecord) {
        self.events
            .emit(Some(id), record.seq, "record", app_view(record));
        let kind = match record.body {
            RecordBody::TurnEnd {
                status: TurnEndStatus::Completed,
                ..
            } => SessionNotificationKind::Completed,
            RecordBody::TurnEnd {
                status: TurnEndStatus::Failed,
                ..
            } => SessionNotificationKind::Failed,
            _ => return,
        };
        self.events.notify(SessionNotification {
            session_id: id.clone(),
            kind,
        });
    }

    fn sessions_changed(&self) {
        self.emit_global("sessions_changed", json!({}));
    }

    fn emit_global(&self, event: &str, payload: Value) {
        let seq = self.global_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.events.emit(None, seq, event, payload);
    }
}

/// The tools of one turn: the agent's own (including the web tools) and the Runtime's.
struct TurnTools<'a> {
    host: &'a Arc<AgentHost>,
    id: &'a UuidV4,
    control: &'a Control,
    source: UserSource,
    skills: Vec<catalog::Skill>,
    runtime: RuntimeTools,
    screen: tokio::sync::Mutex<Option<Box<dyn tools::ScreenLease>>>,
}

impl Tools for TurnTools<'_> {
    fn call<'a>(&'a self, call: &'a ToolCall, control: &'a Control) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let answer = match call.name.as_str() {
                "skill" => tools::parse_call::<contract::SkillCall>(call).and_then(|parsed| {
                    let contract::SkillCall::Load(input) = parsed;
                    tools::load_skill(&self.skills, &input.name, input.file.as_deref())
                        .map(Value::from)
                }),
                // A read: a stop drops it.
                "fetch" => match tools::parse_call::<contract::FetchCall>(call) {
                    Ok(contract::FetchCall::Get(input)) => tokio::select! {
                        fetched = tools::fetch(&self.host.http, &input.url) => fetched.map(Value::from),
                        () = control.wait_stop() => return runner::cancelled_output(),
                    },
                    Err(error) => Err(error),
                },
                contract::WEB_SEARCH_OPERATION => {
                    match tools::parse_call::<contract::WebSearchCall>(call) {
                        Ok(contract::WebSearchCall::Query(input)) => {
                            let result =
                                self.runtime.web_search(&self.skills, input, control).await;
                            if control.stopped() {
                                return runner::cancelled_output();
                            }
                            result
                        }
                        Err(error) => Err(error),
                    }
                }
                "session" => tools::parse_call::<contract::SessionCall>(call)
                    .and_then(|parsed| self.session(parsed)),
                "visual" => {
                    let mut screen = self.screen.lock().await;
                    if screen.is_none() {
                        let lease = tokio::select! {
                            lease = self.runtime.port.acquire_screen() => lease,
                            () = control.wait_stop() => return runner::cancelled_output(),
                        };
                        match lease {
                            Ok(lease) => *screen = lease,
                            Err(error) => return tool_error(error.reason),
                        }
                    }
                    let lease = screen.as_ref().map(|screen| screen.id());
                    return self
                        .runtime
                        .dispatch(call, control, lease)
                        .await
                        .unwrap_or_else(tool_error);
                }
                _ => return self.runtime.call(call, control).await,
            };
            let (outcome, output) = match answer {
                Ok(output) => (contract::ToolOutcome::Ok, output),
                Err(error) => (contract::ToolOutcome::Error, Value::from(error)),
            };
            ToolOutput {
                outcome,
                output,
                images: Vec::new(),
                diffs: Vec::new(),
            }
        })
    }
}

fn tool_error(reason: impl Into<String>) -> ToolOutput {
    ToolOutput {
        outcome: contract::ToolOutcome::Error,
        output: json!(reason.into()),
        images: Vec::new(),
        diffs: Vec::new(),
    }
}

impl TurnTools<'_> {
    fn session(&self, call: contract::SessionCall) -> Result<Value, String> {
        let text = |error: DomainError| error.reason.to_owned();
        match call {
            contract::SessionCall::List(_) => self.host.list().map_err(text),
            contract::SessionCall::Read(input) => self
                .host
                .read_for_model(&input.id, input.before_seq)
                .map_err(text),
            contract::SessionCall::Create(input) => {
                // A conversation that session.create started cannot start another.
                if self.source == UserSource::Session {
                    return Err(
                        "a conversation started by session.create cannot create another".into(),
                    );
                }
                let id = self
                    .host
                    .create(input.agent, None, input.title)
                    .map_err(text)?;
                self.host
                    .start(&id, user_record(input.prompt, UserSource::Session))
                    .map_err(text)?;
                Ok(json!({"id": id, "state": "started"}))
            }
            contract::SessionCall::Rename(input) => {
                self.host.rename(&input.id, input.title).map_err(text)
            }
            contract::SessionCall::Compact(input) => {
                if input.id == *self.id {
                    self.control.compact_after();
                    return Ok(json!({"state": "this conversation is summarized after this turn"}));
                }
                self.host.compact(&input.id).map_err(text)
            }
            contract::SessionCall::Stop(input) => {
                if input.id == *self.id {
                    return Err("this is your own conversation: end your reply to stop".into());
                }
                self.host.stop(&input.id).map_err(text)
            }
            contract::SessionCall::Delete(input) => {
                if input.id == *self.id {
                    return Err("this is your own conversation: it cannot delete itself".into());
                }
                self.host.delete(&input.id).map_err(text)
            }
        }
    }
}

struct SessionEvents<'a> {
    host: &'a AgentHost,
    id: &'a UuidV4,
    live: &'a Live,
}

impl Events for SessionEvents<'_> {
    fn delta(&self, event: &StreamEvent<'_>) {
        // A delta belongs to the record it becomes, which takes the next sequence number.
        let seq = lock(&self.live.transcript).next_seq();
        let payload = match event {
            StreamEvent::Thinking(text) => json!({"kind": "thinking", "text": text}),
            StreamEvent::Text(text) => json!({"kind": "text", "text": text}),
            StreamEvent::ToolCall { id, name } => {
                json!({"kind": "tool_call", "call_id": id, "tool": name})
            }
        };
        self.host.events.emit(Some(self.id), seq, "delta", payload);
    }

    fn record(&self, record: &TranscriptRecord) {
        self.host.emit_record(self.id, record);
    }

    fn retry(
        &self,
        attempt: u32,
        delay: std::time::Duration,
        error: &crate::provider::ProviderError,
    ) {
        let seq = lock(&self.live.transcript).next_seq();
        let payload = json!({
            "attempt": attempt,
            "delay_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "cause": error.failure.code(),
            "message": error.message,
        });
        self.host.events.emit(Some(self.id), seq, "retry", payload);
    }
}

/// Tool output longer than this reaches the App as a preview; `session.record` reads it whole.
const APP_OUTPUT_PREVIEW: usize = 4096;

/// A record as snapshots and events carry it: a diff keeps only its line counts and a long
/// tool output becomes a preview; the App reads the whole record by seq when it opens one
/// (architecture.md §4.6, §6).
fn app_view(record: &TranscriptRecord) -> Value {
    let mut view = json!(record);
    let body = &mut view["body"];
    if body["kind"] == "diff"
        && let Some(change) = body["change"].as_object_mut()
    {
        change.remove("diff");
    }
    if body["kind"] == "tool_result" {
        let output = body["output"].to_string();
        if output.len() > APP_OUTPUT_PREVIEW {
            let end = output
                .char_indices()
                .map(|(index, _)| index)
                .take_while(|index| *index <= APP_OUTPUT_PREVIEW)
                .last()
                .unwrap_or(0);
            body["output"] = json!(&output[..end]);
            body["output_truncated"] = json!(true);
        }
    }
    view
}

/// `text` cut to at most `limit` bytes at a character boundary, marked when cut.
fn cut_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[cut at {end} of {} bytes]", &text[..end], text.len())
}

/// `text` cut to take at most `limit` bytes once written as a JSON string: a quote, a newline or
/// a control character takes more there than its own bytes, so a raw cut alone can overrun.
fn cut_json_text(text: &str, limit: usize) -> String {
    let written = |text: &str| serde_json::to_string(text).map_or(usize::MAX, |json| json.len());
    let mut keep = limit;
    let mut cut = cut_text(text, keep);
    while written(&cut) > limit && keep > 0 {
        keep = keep.saturating_sub((written(&cut) - limit).max(1));
        cut = cut_text(text, keep);
    }
    cut
}

/// A record cut to about `room` bytes of JSON: its longest text (a tool output, a message) is
/// shortened and the record marked `cut`.
fn shrink_record(mut record: Value, room: usize) -> Value {
    for key in ["output", "text", "arguments"] {
        let Some(field) = record["body"].get(key) else {
            continue;
        };
        let text = match field {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let over = record.to_string().len().saturating_sub(room);
        let keep = text.len().saturating_sub(over + 64);
        record["body"][key] = json!(cut_text(&text, keep));
        record["cut"] = json!(true);
        if record.to_string().len() <= room {
            break;
        }
    }
    record
}

/// A blob as the model gets it: an image it can see, or text standing in for it.
fn resolve_blob(blobs: &Path, vision: bool, name: &str) -> Part {
    // A file picked on the phone reaches the model as its path, which its tools can open.
    if is_device_file(name) {
        return Part::Text(format!("[attached file: {name}]"));
    }
    let path = blobs.join(name);
    // A file the user sent as a file stays a file, whatever its extension.
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|_| !name.starts_with(UPLOAD_PREFIX));
    let media_type = match extension {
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

/// Whether the latest model output since the latest summary came from another provider.
fn provider_switched(records: &[TranscriptRecord], provider: &str) -> bool {
    let records = crate::store::effective(records);
    records
        .iter()
        .rev()
        .take_while(|record| !matches!(record.body, contract::RecordBody::Summary { .. }))
        .find_map(|record| record.model.as_deref())
        .and_then(|model| model.split_once('/'))
        .is_some_and(|(previous, _)| previous != provider)
}

/// The source of the record that opened the current turn.
fn turn_source(records: &[TranscriptRecord]) -> UserSource {
    crate::store::effective(records)
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            contract::RecordBody::User { source, .. }
                if matches!(
                    source,
                    UserSource::User | UserSource::Automation | UserSource::Session
                ) =>
            {
                Some(*source)
            }
            _ => None,
        })
        .unwrap_or(UserSource::User)
}

fn first_source(records: &[TranscriptRecord]) -> Option<UserSource> {
    records.iter().find_map(|record| match &record.body {
        contract::RecordBody::User { source, .. } => Some(*source),
        _ => None,
    })
}

const TITLE_PROMPT: &str = "Return only a short title for the conversation, in its language. \
    Use up to 12 Chinese characters of width. Omit quotation marks, markdown and final punctuation.";
const TITLE_OUTPUT_TOKENS: u64 = 64;

struct TitleInput {
    end_seq: u64,
    user: String,
    answer: String,
}

struct PendingTitle(Arc<AgentHost>);

impl Drop for PendingTitle {
    fn drop(&mut self) {
        self.0.title_requests.fetch_sub(1, Ordering::AcqRel);
        self.0.events.activity_changed();
    }
}

/// Only the first conversational exchange may supply an automatic title.
fn first_title_input(records: &[TranscriptRecord]) -> Option<TitleInput> {
    use contract::{RecordBody, TurnEndStatus};
    let records = crate::store::effective(records);
    let end = records.last()?;
    if !matches!(
        end.body,
        RecordBody::TurnEnd {
            status: TurnEndStatus::Completed,
            error: None,
            ..
        }
    ) {
        return None;
    }
    if records.iter().any(|record| {
        record.seq < end.seq
            && matches!(
                record.body,
                RecordBody::TurnEnd {
                    status: TurnEndStatus::Completed,
                    ..
                }
            )
    }) {
        return None;
    }
    let mut openings = records.iter().filter_map(|record| match &record.body {
        RecordBody::User {
            text,
            source: UserSource::User | UserSource::Automation | UserSource::Session,
            ..
        } => Some(text),
        _ => None,
    });
    let user = openings.next()?.clone();
    if openings.next().is_some() {
        return None;
    }
    let answer = records.iter().rev().find_map(|record| match &record.body {
        RecordBody::Assistant {
            text,
            complete: true,
            ..
        } if !text.trim().is_empty() => Some(text.clone()),
        _ => None,
    })?;
    Some(TitleInput {
        end_seq: end.seq,
        user,
        answer,
    })
}

fn trim_title(text: &str) -> String {
    const MAX_HALF_WIDTHS: u32 = 24;
    let trim = |ch: char| {
        ch.is_whitespace()
            || matches!(ch, '"' | '\'' | '\u{0060}' | '\u{2018}'..='\u{201f}' | '\u{300c}'..='\u{300f}')
    };
    let line = text
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim_matches(trim);
    let mut remaining = MAX_HALF_WIDTHS;
    let mut title = String::new();
    for ch in line.chars() {
        let width = if matches!(ch as u32,
            0x3000 | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60 | 0xFFE0..=0xFFE6 | 0x20000..=0x323AF
        ) {
            2
        } else {
            1
        };
        if width > remaining {
            break;
        }
        remaining -= width;
        title.push(ch);
    }
    title
        .trim_end_matches(|ch| {
            trim(ch)
                || matches!(
                    ch,
                    '.' | ','
                        | '!'
                        | '?'
                        | ':'
                        | ';'
                        | '\u{3001}'
                        | '\u{3002}'
                        | '\u{ff01}'
                        | '\u{ff0c}'
                        | '\u{ff1a}'
                        | '\u{ff1b}'
                        | '\u{ff1f}'
                )
        })
        .to_owned()
}

/// The first line of a message, cut to [TITLE_CHARS] characters.
fn default_title(text: &str) -> String {
    const TITLE_CHARS: usize = 40;
    let line = text.trim().lines().next().unwrap_or_default().trim();
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    title
}

fn masked(providers: &Providers) -> Value {
    json!({"providers": providers.0.iter().map(|provider| json!({
        "name": provider.name,
        "protocol": provider.protocol,
        "base_url": provider.base_url,
        "api_key_set": !provider.api_key.is_empty(),
        "models": provider.models,
    })).collect::<Vec<_>>()})
}

fn problem_view(problems: &[catalog::Problem]) -> Value {
    json!(problems
        .iter()
        .map(|problem| json!({"path": problem.path.display().to_string(), "reason": problem.reason}))
        .collect::<Vec<_>>())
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

/// Bytes and file count of one kind of stored file.
#[derive(Default, serde::Serialize)]
struct Usage {
    bytes: u64,
    files: u64,
}

impl Usage {
    fn add(&mut self, size: u64) {
        self.bytes += size;
        self.files += 1;
    }
}

/// The regular files directly in `directory`, with their sizes; none when it is missing.
/// An attachment the App's file picker named by its full path on the phone, not an upload.
fn is_device_file(name: &str) -> bool {
    Path::new(name).is_absolute()
}

/// One page of a folder listing, bounded even when the directory is large.
const LIST_LIMIT: usize = 512;

/// One folder for the App's file picker (ui.md §2.2): folders first, then files, each by name.
/// The daemon runs as root, so the picker sees the same files as the agent.
fn list_directory(path: &Path, after: Option<FileListCursor>) -> Result<Value, DomainError> {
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

fn files_in(directory: &Path) -> impl Iterator<Item = (String, u64)> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some((
                entry.file_name().to_string_lossy().into_owned(),
                metadata.len(),
            ))
        })
}

/// Everything under `directory`, recursively.
fn tree_usage(directory: &Path) -> Usage {
    let mut usage = Usage::default();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() => pending.push(entry.path()),
                Ok(metadata) => usage.add(metadata.len()),
                Err(_) => {}
            }
        }
    }
    usage
}

fn is_upload(name: &str) -> bool {
    name.starts_with(UPLOAD_PREFIX) || name.starts_with(IMAGE_UPLOAD_PREFIX)
}

fn is_image_upload(name: &str) -> bool {
    name.starts_with(IMAGE_UPLOAD_PREFIX) && is_upload_name(name)
}

fn is_upload_name(name: &str) -> bool {
    is_upload(name)
        && !name.ends_with(".part")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn upload_name(payload: &Value) -> Result<String, DomainError> {
    payload["upload"]
        .as_str()
        .filter(|name| is_upload_name(name))
        .map(str::to_owned)
        .ok_or_else(|| DomainError::invalid("upload is missing or invalid"))
}

fn session_id(payload: &Value) -> Result<UuidV4, DomainError> {
    payload["id"]
        .as_str()
        .and_then(|id| UuidV4::parse(id).ok())
        .ok_or_else(|| DomainError::invalid("session id is missing or invalid"))
}

fn not_running() -> DomainError {
    DomainError::new(ErrorCode::StaleReference, "the session has no running turn")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_title_respects_half_widths_and_removes_punctuation() {
        assert_eq!(
            trim_title("\u{201c}\u{4efb}\u{52a1} ABC\u{3002}\u{201d}"),
            "\u{4efb}\u{52a1} ABC"
        );
        assert_eq!(
            trim_title("abcdefghijklmnopqrstuvwxyz"),
            "abcdefghijklmnopqrstuvwx"
        );
        assert_eq!(
            trim_title(&format!("a{}tail", "\u{ff21}".repeat(12))),
            format!("a{}", "\u{ff21}".repeat(11)),
        );
    }

    #[test]
    fn an_oversized_record_is_cut_to_fit_not_dropped() {
        let record = json!({"seq": 7, "at_ms": 0, "body": {
            "kind": "tool_result", "call_id": "c", "outcome": "ok", "output": "é".repeat(50_000),
        }});
        let cut = shrink_record(record, 10_000);
        assert!(cut.to_string().len() <= 10_000);
        assert_eq!(cut["seq"], 7);
        assert_eq!(cut["cut"], true);
        assert!(cut["body"]["output"].as_str().unwrap().contains("[cut at"));
        assert_eq!(cut_text("short", 100), "short");
    }

    #[test]
    fn a_summary_is_cut_to_its_written_size() {
        // A control character takes six bytes once escaped, a quote or a newline two.
        let summary = "\u{1}\"\n".repeat(20_000);
        let cut = cut_json_text(&summary, 16_384);
        assert!(serde_json::to_string(&cut).unwrap().len() <= 16_384);
        assert!(cut.contains("[cut at"));
        assert_eq!(cut_json_text("plain", 100), "plain");
    }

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
