//! Shared agent state, configuration views, App requests,
//! and module-level lifecycle hooks (architecture.md §4.3, §6).

use crate::agent::backend::Backend;
use crate::agent::catalog::{self, SkillSource};
use crate::agent::catalog_edit::CatalogWrites;
use crate::agent::files::list_directory;
use crate::agent::images::upload_name;
use crate::agent::message::{
    FileListCursor, SESSION_IMAGE, SessionImageRequest, SessionNotification,
    SessionNotificationKind,
};
use crate::agent::records::{RecordBody, TranscriptRecord, TurnEndStatus};
use crate::agent::runner::{self, Control, HttpModel, SessionState};
use crate::agent::sessions::app_view;
use crate::agent::settings::{ConfigStore, Providers, Settings};
use crate::agent::store::{SessionStore, Transcript};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::id::UuidV4;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

pub const MAX_RUNNING: usize = 4;
/// The model facts the module ships, generated from models.dev when the module is built.
const MODEL_CATALOG: &str = "catalog/models.json";
/// How long the App waits for a provider's model list.
const MODEL_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
pub const DEFAULT_AGENT: &str = "geek";

/// Events emitted by the agent and consumed by the daemon's frontend link.
type Emit = dyn Fn(Option<&UuidV4>, u64, &str, Value) + Send + Sync;

pub(crate) struct AgentEvents {
    pub emit: Box<Emit>,
    pub notify: Box<dyn Fn(SessionNotification) + Send + Sync>,
    pub activity_changed: Box<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceFacts {
    pub device: String,
    pub android: String,
    /// The system build the maker's name does not tell (LineageOS on a OnePlus, say).
    pub system: String,
    pub root_manager: String,
    pub timezone: String,
}

#[derive(Clone, Debug, Default)]
pub struct TurnDeviceFacts {
    pub time: String,
    pub foreground_app: Option<String>,
    /// On or off, and whether the lock screen shows.
    pub screen: Option<String>,
    pub battery: Option<String>,
    pub free_data: Option<String>,
    pub network: Option<String>,
}

/// Lock order: `run`, then `transcript`, then `running`. Never take `run` while holding
/// `transcript`.
pub(crate) struct Live {
    pub(crate) transcript: Mutex<Transcript>,
    /// Present while a run is queued or running.
    pub(crate) run: Mutex<Option<Arc<Control>>>,
    pub(crate) running: Mutex<bool>,
}

pub(crate) struct Agent {
    pub(crate) base: PathBuf,
    pub(crate) module_root: PathBuf,
    pub(crate) version: String,
    pub(crate) sessions: SessionStore,
    pub(crate) config: ConfigStore,
    pub(crate) catalog_writes: Mutex<CatalogWrites>,
    pub(crate) backend: Backend,
    pub(crate) device: fn() -> DeviceFacts,
    pub(crate) turn_device: fn() -> TurnDeviceFacts,
    pub(crate) events: AgentEvents,
    pub(crate) http: reqwest::Client,
    pub(crate) reactor: tokio::runtime::Runtime,
    pub(crate) slots: Arc<tokio::sync::Semaphore>,
    pub(crate) live: Mutex<HashMap<String, Arc<Live>>>,
    pub(crate) global_seq: AtomicU64,
    pub(crate) title_requests: AtomicUsize,
}

impl Agent {
    pub fn new(
        base: &Path,
        module_root: &Path,
        version: &str,
        backend: Backend,
        device: fn() -> DeviceFacts,
        turn_device: fn() -> TurnDeviceFacts,
        events: AgentEvents,
    ) -> Result<Arc<Self>, ToolError> {
        if let Err(error) = CatalogWrites::discard_interrupted_import(base) {
            eprintln!("harnessgeekd: cannot clear an interrupted skill import: {error}");
        }
        let reactor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("harnessgeek-agent")
            .enable_all()
            .build()
            .map_err(|error| {
                ToolError::os(
                    ErrorCode::InternalError,
                    "cannot start the agent reactor",
                    &error,
                )
            })?;
        let http = crate::agent::provider::http_client().map_err(|_| {
            ToolError::new(ErrorCode::InternalError, "cannot build the HTTP client")
        })?;
        Ok(Arc::new(Self {
            base: base.to_path_buf(),
            module_root: module_root.to_path_buf(),
            version: version.to_owned(),
            sessions: SessionStore::new(base),
            config: ConfigStore::new(base),
            catalog_writes: Mutex::default(),
            backend,
            device,
            turn_device,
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
    #[cfg(unix)]
    pub fn keeps_daemon_active(&self) -> bool {
        self.busy() || self.title_requests.load(Ordering::Acquire) != 0
    }

    /// Appends the active Agent reasons keeping the daemon resident.
    #[cfg(unix)]
    pub fn activity_reasons(&self, reasons: &mut Vec<&'static str>) {
        if self.busy() {
            reasons.push("agent_turn");
        }
        if self.title_requests.load(Ordering::Acquire) != 0 {
            reasons.push("title_generation");
        }
    }

    pub fn permits_notice(&self, notice: &SessionNotification) -> Result<bool, ToolError> {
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

    pub(crate) fn http_model(
        &self,
        provider: &crate::agent::settings::ProviderConfig,
        spec: &crate::agent::settings::ModelSpec,
    ) -> HttpModel {
        HttpModel {
            client: self.http.clone(),
            protocol: provider.protocol,
            base_url: provider.base_url.clone(),
            api_key: provider.api_key.clone(),
            spec: spec.clone(),
        }
    }

    pub(crate) fn providers_view(&self) -> Result<Value, ToolError> {
        self.config.providers().map(|providers| masked(&providers))
    }

    pub(crate) fn set_providers(&self, payload: &Value) -> Result<Value, ToolError> {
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
            .map_err(|_| ToolError::invalid("providers are invalid"))?;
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
    ) -> Result<(), ToolError> {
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
    pub(crate) fn list_models(&self, payload: &Value) -> Result<Value, ToolError> {
        let protocol: crate::agent::settings::Protocol =
            serde_json::from_value(payload["protocol"].clone())
                .map_err(|_| ToolError::invalid("protocol is invalid"))?;
        let base_url = payload["base_url"]
            .as_str()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| ToolError::invalid("base_url is required"))?;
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
                    .ok_or_else(|| ToolError::invalid("an API key is required"))?
            }
        };
        // The timer is made inside the reactor, which it needs.
        let listed = self.reactor.block_on(async {
            tokio::time::timeout(
                MODEL_LIST_TIMEOUT,
                crate::agent::provider::models::list(
                    &self.http,
                    protocol,
                    base_url.trim(),
                    &api_key,
                ),
            )
            .await
        });
        Ok(match listed {
            Ok(Ok(mut models)) => {
                let catalog = std::fs::read(self.module_root.join(MODEL_CATALOG))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                if let Some(catalog) = catalog {
                    crate::agent::provider::models::fill_from_catalog(
                        &mut models,
                        protocol,
                        &catalog,
                    );
                }
                for model in &mut models {
                    if let (Some(context), Some(output)) = (model.context_window, model.max_output)
                        && output >= context
                    {
                        model.max_output = None;
                    }
                }
                json!({"models": models, "default_thinking_enabled": crate::agent::settings::DEFAULT_THINKING_ENABLED})
            }
            Ok(Err(error)) => json!({"models": [], "failure": {
                "cause": error.failure.code(), "message": error.message,
            }}),
            Err(_) => json!({"models": [], "failure": {
                "cause": "timeout", "message": "the provider did not answer in time",
            }}),
        })
    }

    pub(crate) fn agents_view(&self) -> Value {
        let (agents, problems) =
            catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        json!({
            "agents": agents.values().map(|agent| json!({
                "name": agent.name, "description": agent.description, "model": agent.model,
                "builtin": agent.builtin,
            })).collect::<Vec<_>>(),
            "problems": problem_view(&problems),
        })
    }

    pub(crate) fn skills_view(&self) -> Result<Value, ToolError> {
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

    pub(crate) fn emit_record(&self, id: &UuidV4, record: &TranscriptRecord) {
        (self.events.emit)(Some(id), record.seq, "record", app_view(record));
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
        (self.events.notify)(SessionNotification {
            session_id: id.clone(),
            kind,
        });
    }

    pub(crate) fn sessions_changed(&self) {
        self.emit_global("sessions_changed", json!({}));
    }

    pub fn emit_global(&self, event: &str, payload: Value) {
        let seq = self.global_seq.fetch_add(1, Ordering::AcqRel) + 1;
        (self.events.emit)(None, seq, event, payload);
    }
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

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Agent {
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
                let title = text("title").ok_or_else(|| ToolError::invalid("title is missing"))?;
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
                let message = text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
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
                let message = text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
                self.answer(&id, message, text("call_id"))
            }),
            "chat.retry" => id().and_then(|id| self.resume(&id)),
            "chat.edit" => id().and_then(|id| {
                let seq = payload["seq"]
                    .as_u64()
                    .filter(|seq| *seq > 0)
                    .ok_or_else(|| ToolError::invalid("seq is missing"))?;
                let message = text("text").ok_or_else(|| ToolError::invalid("text is missing"))?;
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
