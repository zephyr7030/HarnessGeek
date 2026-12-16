//! Turn admission, queuing, execution, compaction, automatic session naming, and tools.

use crate::agent::catalog::{self, AgentDef, SkillSource};
use crate::agent::compact;
use crate::agent::images::{is_device_file, is_upload_name, resolve_blob};
use crate::agent::message::{SessionNotification, SessionNotificationKind};
use crate::agent::prompt::{self, FixedFacts, TurnFacts};
use crate::agent::provider::{ChatRequest, Message, Part, StreamEvent, ToolCall};
use crate::agent::records::{self, TranscriptRecord, UserSource};
use crate::agent::runner::{
    self, BoxFuture, Control, Events, HttpModel, Model, Session, SessionState, ToolOutput, Tools, TurnOutcome,
    TurnSetup, user_record, user_record_with,
};
use crate::agent::sessions::default_title;
use crate::agent::settings::{ModelSpec, ProviderConfig, Settings};
use crate::agent::state::{Agent, Live, lock};
use crate::agent::store::{SessionMeta, TitleOrigin};
use crate::agent::tool_inputs;
use crate::agent::tools::{self, BackendTools, tool_specs};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::id::UuidV4;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

const MISSING_SESSION_AGENT: &str = "the session's agent does not exist";
const TITLE_PROMPT: &str = "Return only a short title for a conversation that opens with the user's \
    message, in the language of that message: at most 24 Latin letters or 12 CJK characters. Omit \
    quotation marks, markdown and final punctuation.";
const TITLE_OUTPUT_TOKENS: u64 = 64;
const TITLE_REASONING_OUTPUT_TOKENS: u64 = 512;

enum BeginKind {
    Direct { rewind_to: Option<u64>, record: Option<records::RecordBody>, model: Option<String> },
    Edit { seq: u64, text: String },
    Regenerate { seq: u64, model: Option<String> },
}

/// The selected configuration belongs to the admitted turn, including time spent queued.
pub(crate) struct TurnConfig {
    meta: SessionMeta,
    agent: AgentDef,
    settings: Settings,
    model_ref: String,
    provider: ProviderConfig,
    spec: ModelSpec,
    thinking: bool,
}

impl TurnConfig {
    fn record_config(&self) -> records::TurnRunConfig {
        records::TurnRunConfig {
            agent: self.meta.agent.clone(),
            model: Some(self.model_ref.clone()),
            thinking: Some(self.thinking),
        }
    }
}

impl Agent {
    pub(crate) fn stop(&self, id: &UuidV4) -> Result<Value, ToolError> {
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
                records::RecordBody::ToolResult {
                    call_id,
                    outcome: records::ToolOutcome::Cancelled,
                    output: json!("the user stopped the turn"),
                    images: Vec::new(),
                },
                records::RecordBody::TurnEnd { status: records::TurnEndStatus::Stopped, error: None, cause: None },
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

    pub(crate) fn send(
        self: &Arc<Self>,
        id: &UuidV4,
        text: String,
        attachments: Vec<String>,
    ) -> Result<Value, ToolError> {
        let _ = self.open(id)?;
        let blobs = self.sessions.blobs(id);
        for name in &attachments {
            // An upload in the session's blobs, or a file on the phone named by its full path.
            let found = if is_device_file(name) {
                Path::new(name).is_file()
            } else {
                is_upload_name(name) && blobs.join(name).is_file()
            };
            if !found {
                return Err(ToolError::new(ErrorCode::NotFound, "an attachment was not uploaded or no longer exists"));
            }
        }
        self.start(
            id,
            records::RecordBody::User { text, attachments, source: UserSource::User, answers_call: None, config: None },
        )
    }

    /// Answers the open question. A `call` names the question answered: an answer sent for a
    /// question that is no longer the open one is refused rather than given to the next.
    pub(crate) fn answer(
        self: &Arc<Self>,
        id: &UuidV4,
        text: String,
        call: Option<String>,
    ) -> Result<Value, ToolError> {
        let live = self.open(id)?;
        {
            let run = lock(&live.run);
            if let Some(call) = &call
                && runner::open_question(lock(&live.transcript).records()).as_ref() != Some(call)
            {
                return Err(ToolError::new(ErrorCode::StaleReference, "that question is no longer open"));
            }
            if let Some(control) = run.as_ref() {
                control.answer(text);
                return Ok(json!({"accepted": true}));
            }
        }
        let answer = runner::answer_record(lock(&live.transcript).records(), text)?;
        self.start(id, answer)
    }

    pub fn start_automation(self: &Arc<Self>, agent: &str, prompt: &str) -> Result<UuidV4, ToolError> {
        let (agents, _) = catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        if !agents.contains_key(agent) {
            return Err(ToolError::new(ErrorCode::NotFound, "the automation's agent does not exist"));
        }
        let id = self.create(Some(agent.to_owned()), None, None)?;
        self.start(&id, user_record(prompt.to_owned(), UserSource::Automation))?;
        Ok(id)
    }

    /// Appends the record that starts or resumes a turn, then runs it.
    pub fn start(self: &Arc<Self>, id: &UuidV4, record: records::RecordBody) -> Result<Value, ToolError> {
        self.begin(id, BeginKind::Direct { rewind_to: None, record: Some(record), model: None })
    }

    /// Runs the session's turn again from its last complete record (the error's "retry").
    pub(crate) fn resume(self: &Arc<Self>, id: &UuidV4) -> Result<Value, ToolError> {
        self.begin(id, BeginKind::Direct { rewind_to: None, record: None, model: None })
    }

    /// Edit and resend: voids the user message at `seq` and everything after it, then sends
    /// `text` in its place with the same attachments.
    pub(crate) fn edit(self: &Arc<Self>, id: &UuidV4, seq: u64, text: String) -> Result<Value, ToolError> {
        self.begin(id, BeginKind::Edit { seq, text })
    }

    /// Regenerate: voids the turn that produced the reply at `seq` back to the message that
    /// opened it and runs that turn again. With `model`, the opening message is voided too and
    /// sent again under the new configuration, so that the turn's answer and retry keep it.
    pub(crate) fn regenerate(
        self: &Arc<Self>,
        id: &UuidV4,
        seq: u64,
        model: Option<String>,
    ) -> Result<Value, ToolError> {
        self.begin(id, BeginKind::Regenerate { seq, model })
    }

    /// The one way a run starts: under the run lock, switches to `model`, voids the records
    /// after `rewind_to`, appends `record`, and runs the turn. A new message needs a session
    /// that is not waiting for an answer. Nothing changes unless the run is accepted.
    fn begin(self: &Arc<Self>, id: &UuidV4, kind: BeginKind) -> Result<Value, ToolError> {
        let live = self.open(id)?;
        let (control, config) = {
            let mut run = lock(&live.run);
            if let Some(existing) = run.as_ref() {
                if let BeginKind::Direct {
                    rewind_to: None,
                    model: None,
                    record: Some(records::RecordBody::User { text, attachments, source: UserSource::User, .. }),
                } = kind
                {
                    existing.interject(text, attachments);
                    return Ok(json!({"accepted": true}));
                }
                return Err(ToolError::new(
                    ErrorCode::RevisionConflict,
                    "a turn is already running; interject instead",
                ));
            }
            // A delete can win after open() returns and before this lock is taken.
            let mut meta = self.sessions.meta(id)?;
            let mut transcript = lock(&live.transcript);
            let (rewind_to, mut record, model) = match kind {
                BeginKind::Direct { rewind_to, record, model } => (rewind_to, record, model),
                BeginKind::Edit { seq, text } => {
                    let attachments = match crate::agent::store::effective(transcript.records())
                        .into_iter()
                        .find(|record| record.seq == seq)
                        .map(|record| &record.body)
                    {
                        Some(records::RecordBody::User { attachments, source: UserSource::User, .. }) => {
                            attachments.clone()
                        }
                        _ => {
                            return Err(ToolError::new(ErrorCode::NotFound, "no message of the user has that seq"));
                        }
                    };
                    let replacement = records::RecordBody::User {
                        text,
                        attachments,
                        source: UserSource::User,
                        answers_call: None,
                        config: None,
                    };
                    (Some(seq - 1), Some(replacement), None)
                }
                BeginKind::Regenerate { seq, model } => {
                    let effective = crate::agent::store::effective(transcript.records());
                    if !effective
                        .iter()
                        .any(|record| record.seq == seq && matches!(record.body, records::RecordBody::Assistant { .. }))
                    {
                        return Err(ToolError::new(ErrorCode::NotFound, "no reply has that seq"));
                    }
                    let opening = effective
                        .iter()
                        .rev()
                        .filter(|record| record.seq < seq)
                        .find(|record| {
                            matches!(
                                record.body,
                                records::RecordBody::User {
                                    source: UserSource::User | UserSource::Automation | UserSource::Session,
                                    ..
                                }
                            )
                        })
                        .map(|record| (record.seq, record.body.clone()))
                        .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "the reply opens no turn"))?;
                    match (opening, model) {
                        ((open_seq, records::RecordBody::User { text, attachments, source, .. }), Some(model)) => {
                            let replacement = records::RecordBody::User {
                                text,
                                attachments,
                                source,
                                answers_call: None,
                                config: None,
                            };
                            (Some(open_seq - 1), Some(replacement), Some(model))
                        }
                        ((open_seq, _), model) => (Some(open_seq), None, model),
                    }
                }
            };
            let kept: Vec<TranscriptRecord> = crate::agent::store::effective(transcript.records())
                .into_iter()
                .filter(|earlier| rewind_to.is_none_or(|to| earlier.seq <= to))
                .cloned()
                .collect();
            let opens_turn = matches!(
                &record,
                Some(records::RecordBody::User { source, .. }) if *source != UserSource::Answer
            );
            let is_resume = record.is_none() && rewind_to.is_none();
            if is_resume {
                if runner::session_state(&kept) != SessionState::Idle {
                    return Err(ToolError::new(ErrorCode::RevisionConflict, "the session is waiting for an answer"));
                }
                if kept.is_empty() {
                    return Err(ToolError::new(ErrorCode::InvalidArgument, "there is no turn to retry"));
                }
            }
            if let Some(records::RecordBody::User { source: UserSource::Answer, answers_call, .. }) = &record {
                match runner::session_state(&kept) {
                    SessionState::Waiting { call_id } if answers_call.as_ref() == Some(&call_id) => {}
                    _ => {
                        return Err(ToolError::new(ErrorCode::StaleReference, "that question is no longer open"));
                    }
                }
            }
            if (opens_turn && runner::session_state(&kept) != SessionState::Idle)
                || (rewind_to.is_some()
                    && matches!(runner::session_state(transcript.records()), SessionState::Waiting { .. }))
            {
                return Err(ToolError::new(ErrorCode::RevisionConflict, "the session is waiting for an answer"));
            }
            let needs_read_init = meta.read_seq.is_none();
            let config = if opens_turn || model.is_some() {
                if let Some(model) = &model {
                    meta.model = Some(model.clone());
                }
                self.turn_config(meta)
            } else {
                let saved = turn_opening_config(&kept);
                self.resolve_turn_config(meta, saved.as_ref())
            };
            if let Err(error) = &config
                && (rewind_to.is_some() || error.reason == MISSING_SESSION_AGENT)
            {
                return Err(error.clone());
            }
            if model.is_some() || needs_read_init {
                let prior_seq = kept.last().map_or(0, |record| record.seq);
                self.sessions.change_meta(id, |meta| {
                    let mut changed = false;
                    if let Some(model) = &model
                        && meta.model.as_ref() != Some(model)
                    {
                        meta.model = Some(model.clone());
                        changed = true;
                    }
                    if meta.read_seq.is_none() {
                        meta.read_seq = Some(prior_seq);
                        changed = true;
                    }
                    changed
                })?;
            }
            if opens_turn
                && let Ok(resolved) = &config
                && let Some(records::RecordBody::User { config: slot, .. }) = &mut record
            {
                *slot = Some(resolved.record_config());
            }
            if let Some(to_seq) = rewind_to {
                let appended = transcript.append(runner::now_ms(), None, records::RecordBody::Rewind { to_seq })?;
                self.emit_record(id, appended);
            }
            if let Some(record) = record {
                let title = match &record {
                    records::RecordBody::User { text, source, .. } if *source != UserSource::Answer => {
                        Some(default_title(text))
                    }
                    _ => None,
                };
                let appended = transcript.append(runner::now_ms(), None, record)?;
                self.emit_record(id, appended);
                // An untitled conversation is named after its first message; the user can rename it.
                if let Some(title) = title
                    && let Err(error) = self.sessions.change_meta(id, |meta| {
                        if !meta.title.is_empty() || meta.title_origin != TitleOrigin::Default {
                            return false;
                        }
                        meta.title = title;
                        true
                    })
                {
                    eprintln!("harnessgeekd: cannot save default session title: {}", error.reason);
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
        mut config: Result<TurnConfig, ToolError>,
    ) {
        self.sessions_changed();
        let host = Arc::clone(self);
        self.reactor.spawn(async move {
            let mut slot_guard = RunSlotGuard::new(Arc::clone(&host), Arc::clone(&live));
            let permit = tokio::select! {
                permit = Arc::clone(&host.slots).acquire_owned() => permit,
                () = control.wait_stop() => {
                    let mut run = lock(&live.run);
                    let mut transcript = lock(&live.transcript);
                    if let Ok(record) = transcript.append(
                        runner::now_ms(),
                        None,
                        records::RecordBody::TurnEnd {
                            status: records::TurnEndStatus::Stopped,
                            error: None,
                            cause: None,
                        },
                    ) {
                        host.emit_record(&id, record);
                    }
                    if let Err(error) = host.keep_unrun(&id, &mut transcript, control.take_pending().0) {
                        host.emit_global("error", json!({"session_id": id, "reason": error.reason}));
                    }
                    *lock(&live.running) = false;
                    *run = None;
                    drop(transcript);
                    drop(run);
                    slot_guard.disarm();
                    host.sessions_changed();
                    return;
                }
            };
            *lock(&live.running) = true;
            host.sessions_changed();
            let mut control = control;
            loop {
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
                    host.emit_global(
                        "error",
                        json!({"session_id": id, "operation": "compact", "reason": error.reason}),
                    );
                }
                // Messages that arrived after the turn's last look become the next turn,
                // decided under the run lock so that none is lost or refused.
                let mut run = lock(&live.run);
                let (mut messages, answer) = control.take_pending();
                let mut transcript = lock(&live.transcript);
                let mut next = Vec::new();
                // Messages sent while the turn went on to ask are what the user said next: they
                // answer the question rather than being dropped.
                let (answer, answer_attachments) = match (&outcome, answer) {
                    (_, Some(answer)) => (Some(answer), Vec::new()),
                    (Ok(TurnOutcome::Waiting { .. }), None) if !messages.is_empty() => {
                        let mut texts = Vec::with_capacity(messages.len());
                        let mut attachments = Vec::new();
                        for item in messages.drain(..) {
                            texts.push(item.text);
                            attachments.extend(item.attachments);
                        }
                        (Some(texts.join("\n\n")), attachments)
                    }
                    _ => (None, Vec::new()),
                };
                if let (Ok(TurnOutcome::Waiting { call_id }), Some(text)) = (&outcome, answer) {
                    next.push(records::RecordBody::User {
                        text,
                        attachments: answer_attachments,
                        source: UserSource::Answer,
                        answers_call: Some(call_id.clone()),
                        config: None,
                    });
                    // Other messages join the resumed turn after the answer.
                    next.extend(
                        messages
                            .drain(..)
                            .map(|item| user_record_with(item.text, item.attachments, UserSource::Interjection)),
                    );
                } else if matches!(&outcome, Ok(TurnOutcome::Completed))
                    && runner::session_state(transcript.records()) == SessionState::Idle
                {
                    next.extend(messages.drain(..).enumerate().map(|(index, item)| {
                        let source = if index == 0 { UserSource::User } else { UserSource::Interjection };
                        user_record_with(item.text, item.attachments, source)
                    }));
                }
                if let Err(error) = outcome {
                    // Close any open tool calls before recording TurnEnd::Failed so the session stays valid,
                    // then preserve pending interjections and atomically clear the run slot under the same lock.
                    if let Ok(closed) = runner::close_open_calls(&mut transcript) {
                        for record in &closed {
                            host.emit_record(&id, record);
                        }
                    }
                    if let Ok(record) = transcript.append(
                        runner::now_ms(),
                        None,
                        records::RecordBody::TurnEnd {
                            status: records::TurnEndStatus::Failed,
                            error: Some(error.reason.to_owned()),
                            cause: None,
                        },
                    ) {
                        host.emit_record(&id, record);
                    }
                    if let Err(keep_err) = host.keep_unrun(&id, &mut transcript, messages) {
                        host.emit_global("error", json!({"session_id": id, "reason": keep_err.reason}));
                    }
                    *lock(&live.running) = false;
                    *run = None;
                    break;
                }
                if let Err(error) = host.keep_unrun(&id, &mut transcript, messages) {
                    if let Ok(closed) = runner::close_open_calls(&mut transcript) {
                        for record in &closed {
                            host.emit_record(&id, record);
                        }
                    }
                    if let Ok(record) = transcript.append(
                        runner::now_ms(),
                        None,
                        records::RecordBody::TurnEnd {
                            status: records::TurnEndStatus::Failed,
                            error: Some(error.reason.to_owned()),
                            cause: None,
                        },
                    ) {
                        host.emit_record(&id, record);
                    }
                    *lock(&live.running) = false;
                    *run = None;
                    break;
                }
                if next.is_empty() {
                    if matches!(outcome, Ok(TurnOutcome::Waiting { .. })) {
                        (host.events.notify)(SessionNotification {
                            session_id: id.clone(),
                            kind: SessionNotificationKind::Question,
                        });
                    }
                    *lock(&live.running) = false;
                    *run = None;
                    break;
                }
                if !matches!(outcome, Ok(TurnOutcome::Waiting { .. })) {
                    config = host.sessions.meta(&id).and_then(|meta| host.turn_config(meta));
                    if let Ok(resolved) = &config
                        && let Some(records::RecordBody::User { config: slot, .. }) = next.first_mut()
                    {
                        *slot = Some(resolved.record_config());
                    }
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
                    if let Ok(closed) = runner::close_open_calls(&mut transcript) {
                        for record in &closed {
                            host.emit_record(&id, record);
                        }
                    }
                    if let Ok(record) = transcript.append(
                        runner::now_ms(),
                        None,
                        records::RecordBody::TurnEnd {
                            status: records::TurnEndStatus::Failed,
                            error: Some(error.reason.to_owned()),
                            cause: None,
                        },
                    ) {
                        host.emit_record(&id, record);
                    }
                    *lock(&live.running) = false;
                    *run = None;
                    break;
                }
                control = Arc::new(Control::default());
                *run = Some(Arc::clone(&control));
            }
            drop(permit);
            slot_guard.disarm();
            host.sessions_changed();
        });
    }

    /// Writes messages no turn will take as the interjections they were sent as: they stay in
    /// the conversation and reach the model with the next message. A stop starts nothing, and
    /// a turn that never ran loses nothing (owner, 2026-12-14).
    fn keep_unrun(
        &self,
        id: &UuidV4,
        transcript: &mut crate::agent::store::Transcript,
        messages: Vec<runner::Interjection>,
    ) -> Result<(), ToolError> {
        for item in messages {
            let body = user_record_with(item.text, item.attachments, UserSource::Interjection);
            let record = transcript.append(runner::now_ms(), None, body)?;
            self.emit_record(id, record);
        }
        Ok(())
    }

    fn resolve_turn_config(
        &self,
        mut meta: SessionMeta,
        saved: Option<&records::TurnRunConfig>,
    ) -> Result<TurnConfig, ToolError> {
        if let Some(saved) = saved {
            meta.agent = saved.agent.clone();
            if saved.model.is_some() {
                meta.model = saved.model.clone();
            }
        }
        let mut config = self.turn_config(meta)?;
        if let Some(saved) = saved
            && let Some(thinking) = saved.thinking
        {
            config.thinking = thinking && config.spec.thinking != crate::agent::settings::ThinkingStyle::None;
        }
        Ok(config)
    }

    fn turn_config(&self, meta: SessionMeta) -> Result<TurnConfig, ToolError> {
        let settings = self.config.settings()?;
        let providers = self.config.providers()?;
        let (agents, _) = catalog::agents(&self.module_root.join("agents"), &self.base.join("agents"));
        let agent = agents
            .get(&meta.agent)
            .cloned()
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, MISSING_SESSION_AGENT))?;
        let model_ref = meta
            .model
            .clone()
            .or_else(|| agent.model.clone())
            .or_else(|| settings.default_model.clone())
            .or_else(|| providers.first())
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "no model is configured"))?;
        let (provider, spec) = providers
            .resolve(&model_ref)
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "the session's model is not configured"))?;
        let thinking = spec.thinking != crate::agent::settings::ThinkingStyle::None && spec.thinking_enabled;
        Ok(TurnConfig { meta, agent, settings, model_ref, provider: provider.clone(), spec: spec.clone(), thinking })
    }

    async fn run(
        self: &Arc<Self>,
        id: &UuidV4,
        live: &Arc<Live>,
        control: &Control,
        config: &TurnConfig,
    ) -> Result<TurnOutcome, ToolError> {
        let TurnConfig { meta, agent, settings, model_ref, provider, spec, thinking } = config;
        let model = self.http_model(provider, spec);
        // Summaries use the session's own model (owner, 2026-12-02); see `summary_model`.
        let summary_model = model.clone();
        let thresholds = compact::Thresholds::new(settings, spec.context_window);
        // Another provider must not receive this one's reasoning: summarize everything before
        // the turn first (architecture.md §4.1).
        if provider_switched(lock(&live.transcript).records(), &provider.name) {
            self.summarize(id, live, &summary_model, thresholds.summary_trigger, true, control).await?;
        }
        let thinking = *thinking;
        let skills_roots = self.skill_roots(agent);
        let (skills, _) = catalog::skills(&skills_roots);
        let skills: Vec<catalog::Skill> = skills
            .into_iter()
            .filter(|skill| agent.allows_skill(&skill.name) && !settings.disabled_skills.contains(&skill.name))
            .collect();
        let workspace_rules = agent
            .workspace
            .as_ref()
            .and_then(|workspace| std::fs::read_to_string(Path::new(workspace).join("AGENTS.md")).ok());
        let device = (self.device)();
        let data_dir = self.base.display().to_string();
        let system = prompt::system_prompt(
            agent,
            &FixedFacts {
                device: &device.device,
                android: &device.android,
                system: &device.system,
                root_manager: &device.root_manager,
                harnessgeek_version: &self.version,
                data_dir: &data_dir,
                timezone: &device.timezone,
                vision: spec.vision,
                session_id: id.as_str(),
            },
            &skills.iter().collect::<Vec<_>>(),
            workspace_rules.as_deref(),
        );
        let source = turn_source(lock(&live.transcript).records());
        let turn = (self.turn_device)();
        let tail = prompt::environment_tail(&TurnFacts {
            source,
            time: &turn.time,
            foreground_app: turn.foreground_app.as_deref(),
            screen: turn.screen.as_deref(),
            battery: turn.battery.as_deref(),
            free_data: turn.free_data.as_deref(),
            network: turn.network.as_deref(),
        });
        let tools: Vec<_> = tool_specs()?.into_iter().filter(|spec| agent.allows_tool(&spec.name)).collect();
        let setup = TurnSetup {
            system,
            tools,
            thinking: thinking && spec.thinking != crate::agent::settings::ThinkingStyle::None,
            tail,
            model_ref: model_ref.clone(),
            can_ask: source != UserSource::Automation,
            thresholds,
        };
        let blobs = self.sessions.blobs(id);
        let runtime_tools = BackendTools {
            backend: self.backend.clone(),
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
            overlay_active: std::sync::atomic::AtomicBool::new(false),
        };
        let vision = spec.vision;
        let resolve = move |name: &str| resolve_blob(&blobs, vision, name);
        let events = SessionEvents { host: self, id, live };
        let session =
            Session { id: id.as_str(), transcript: &live.transcript, resolve: &resolve, events: &events, control };
        let outcome = runner::run_turn(&session, &setup, &model, &summary_model, &tools).await?;
        if matches!(outcome, TurnOutcome::Completed)
            && meta.title_origin == TitleOrigin::Default
            && let Some(input) = first_title_input(lock(&live.transcript).records())
        {
            self.spawn_title(id.clone(), Arc::clone(live), model, input);
        }
        Ok(outcome)
    }

    fn spawn_title(self: &Arc<Self>, id: UuidV4, live: Arc<Live>, mut model: HttpModel, input: TitleInput) {
        if input.user.trim().is_empty() {
            return;
        }
        self.title_requests.fetch_add(1, Ordering::AcqRel);
        (self.events.activity_changed)();
        let title_request = PendingTitle(Arc::clone(self));
        self.reactor.spawn(async move {
            let pending = title_request;
            let host = &pending.0;
            let cap = match model.spec.thinking {
                crate::agent::settings::ThinkingStyle::ReasoningEffort
                | crate::agent::settings::ThinkingStyle::ThinkingLevel => TITLE_REASONING_OUTPUT_TOKENS,
                _ => TITLE_OUTPUT_TOKENS,
            };
            model.spec.max_output = model.spec.max_output.min(cap);
            let messages = [Message::User(vec![Part::Text(input.user)])];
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
                    eprintln!("harnessgeekd: cannot generate session title: {}", error.failure.code());
                    return;
                }
            };
            let title = trim_title(&completion.text);
            if title.is_empty() {
                eprintln!("harnessgeekd: model returned an empty session title");
                return;
            }
            let transcript = lock(&live.transcript);
            if !crate::agent::store::effective(transcript.records()).iter().any(|record| record.seq == input.end_seq) {
                return;
            }
            let changed = host.sessions.set_generated_title(&id, title);
            drop(transcript);
            match changed {
                Ok(true) => host.sessions_changed(),
                Ok(false) => {}
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => eprintln!("harnessgeekd: cannot save generated session title: {}", error.reason),
            }
        });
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
    ) -> Result<(), ToolError> {
        let range = {
            let transcript = lock(&live.transcript);
            let records = transcript.records();
            let effective = crate::agent::store::effective(records);
            let first = effective.first().map(|record| record.seq);
            let before = if before_turn {
                effective
                    .iter()
                    .rposition(|record| {
                        matches!(
                            record.body,
                            records::RecordBody::User {
                                source: UserSource::User | UserSource::Automation | UserSource::Session,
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
                result.map_err(|_| ToolError::new(ErrorCode::IoError, "the summary request failed"))?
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
            records::RecordBody::Summary { text: summary, first_seq, last_seq },
        )?;
        self.emit_record(id, record);
        Ok(())
    }

    /// The App's manual compaction: a full summary, run like a turn so that messages sent
    /// meanwhile wait for it and then start the next turn.
    pub(crate) fn compact(self: &Arc<Self>, id: &UuidV4) -> Result<Value, ToolError> {
        let live = self.open(id)?;
        let (control, config) = {
            let mut run = lock(&live.run);
            if run.is_some() {
                return Err(ToolError::new(ErrorCode::RevisionConflict, "wait for the turn to end"));
            }
            // The summary would take in the open question, and its answer then pairs with nothing.
            if matches!(runner::session_state(lock(&live.transcript).records()), SessionState::Waiting { .. }) {
                return Err(ToolError::new(ErrorCode::RevisionConflict, "answer or stop the question first"));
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
            let mut slot_guard = RunSlotGuard::new(Arc::clone(&host), Arc::clone(&live));
            let done = host.compact_now(&id, &live, &control, &config).await;
            let stopped = control.stopped();
            let pending = {
                let mut run = lock(&live.run);
                let pending = run.take().map(|control| control.take_pending().0).unwrap_or_default();
                if stopped && !pending.is_empty() {
                    let mut transcript = lock(&live.transcript);
                    if let Err(error) = host.keep_unrun(&id, &mut transcript, pending) {
                        host.emit_global("error", json!({"session_id": id, "reason": error.reason}));
                    }
                    *lock(&live.running) = false;
                    Vec::new()
                } else {
                    *lock(&live.running) = false;
                    pending
                }
            };
            slot_guard.disarm();
            if let Err(error) = done {
                // Named, so the App can tell a failed compaction from a message it could not send.
                host.emit_global("error", json!({"session_id": id, "operation": "compact", "reason": error.reason}));
            }
            host.sessions_changed();
            for item in pending {
                if let Err(error) = host.send(&id, item.text, item.attachments) {
                    host.emit_global("error", json!({"session_id": id, "reason": error.reason}));
                }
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
    ) -> Result<(), ToolError> {
        let model = self.http_model(&config.provider, &config.spec);
        let thresholds = compact::Thresholds::new(&config.settings, config.spec.context_window);
        self.summarize(id, live, &model, thresholds.summary_trigger, false, control).await
    }

    fn skill_roots(&self, agent: &AgentDef) -> Vec<(std::path::PathBuf, SkillSource)> {
        let mut roots = Vec::new();
        if let Some(workspace) = &agent.workspace {
            roots.push((Path::new(workspace).join(".agents/skills"), SkillSource::Workspace));
        }
        roots.push((self.base.join("skills"), SkillSource::User));
        roots.push((self.module_root.join("skills"), SkillSource::Builtin));
        roots
    }
}

/// The tools of one turn: the agent's own (including the web tools) and the Runtime's.
struct TurnTools<'a> {
    host: &'a Arc<Agent>,
    id: &'a UuidV4,
    control: &'a Control,
    source: UserSource,
    skills: Vec<catalog::Skill>,
    runtime: BackendTools,
    screen: tokio::sync::Mutex<Option<Arc<crate::tools::screen::ScreenPermit>>>,
    overlay_active: std::sync::atomic::AtomicBool,
}

impl Drop for TurnTools<'_> {
    fn drop(&mut self) {
        if self.overlay_active.swap(false, std::sync::atomic::Ordering::AcqRel) {
            (self.host.events.screen_overlay)(json!({"active": false}));
        }
    }
}

fn visual_step_action(arguments: &Value) -> &'static str {
    let action = arguments.get("action").and_then(Value::as_str).unwrap_or_default();
    match action {
        "observe" => "observe",
        "view" => "view",
        "return_to_chat" => "returning",
        "interact" => {
            match arguments.pointer("/input/operation").or_else(|| arguments.get("operation")).and_then(Value::as_str) {
                Some("tap") => "tap",
                Some("long_press") => "long_press",
                Some("swipe") => "swipe",
                Some("text") => "text",
                Some("key") => "key",
                _ => "operating",
            }
        }
        _ => "operating",
    }
}

impl Tools for TurnTools<'_> {
    fn call<'a>(&'a self, call: &'a ToolCall, control: &'a Control) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let answer = match call.name.as_str() {
                "skill" => match tools::parse_call::<tool_inputs::SkillCall>(call) {
                    Ok(tool_inputs::SkillCall::Load(input)) => {
                        match tools::load_skill(&self.skills, &input.name, input.file.as_deref()) {
                            Ok(text) => Ok(Value::from(text)),
                            Err(error) => {
                                return ToolOutput {
                                    outcome: records::ToolOutcome::Error,
                                    output: error,
                                    images: Vec::new(),
                                    diffs: Vec::new(),
                                };
                            }
                        }
                    }
                    Err(error) => Err(error),
                },
                // A read: a stop drops it.
                "fetch" => match tools::parse_call::<tool_inputs::FetchCall>(call) {
                    Ok(tool_inputs::FetchCall::Get(input)) => tokio::select! {
                        fetched = tools::fetch(&self.host.http, &input.url) => fetched.map(Value::from),
                        () = control.wait_stop() => return runner::cancelled_output(),
                    },
                    Err(error) => Err(error),
                },
                tool_inputs::WEB_SEARCH_OPERATION => match tools::parse_call::<tool_inputs::WebSearchCall>(call) {
                    Ok(tool_inputs::WebSearchCall::Query(input)) => {
                        let result = self.runtime.web_search(&self.skills, input, control).await;
                        if control.stopped() {
                            return runner::cancelled_output();
                        }
                        result
                    }
                    Err(error) => Err(error),
                },
                "session" => match tools::parse_call::<tool_inputs::SessionCall>(call) {
                    Ok(parsed) => {
                        // A read may first wait for another conversation's run to end, so a
                        // conversation this one created can be read back with its result.
                        if let tool_inputs::SessionCall::Read(input) = &parsed
                            && let (Some(id), Some(wait_ms)) = (&input.id, input.wait_ms)
                            && id != self.id
                        {
                            let deadline =
                                tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms.min(600_000));
                            while self.host.is_active(id) && tokio::time::Instant::now() < deadline {
                                tokio::select! {
                                    () = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
                                    () = control.wait_stop() => return runner::cancelled_output(),
                                }
                            }
                        }
                        self.session(parsed)
                    }
                    Err(error) => Err(error),
                },
                "visual" => {
                    let mut screen = self.screen.lock().await;
                    if screen.is_none() {
                        let lease = tokio::select! {
                            lease = self.runtime.backend.acquire_screen() => lease,
                            () = control.wait_stop() => return runner::cancelled_output(),
                        };
                        match lease {
                            Ok(lease) => *screen = lease,
                            Err(error) => return tool_error(error.reason),
                        }
                    }
                    let title = self.host.sessions.meta(self.id).ok().map(|meta| meta.title).unwrap_or_default();
                    let step_action = visual_step_action(&call.arguments);
                    let is_return = step_action == "returning";
                    self.overlay_active.store(true, std::sync::atomic::Ordering::Release);
                    (self.host.events.screen_overlay)(json!({
                        "active": true,
                        "session_id": self.id,
                        "title": title,
                        "step_action": step_action,
                    }));
                    let lease = screen.as_ref().map(|screen| screen.id());
                    let output = self.runtime.dispatch(call, control, lease).await.unwrap_or_else(tool_error);
                    if is_return && output.outcome == records::ToolOutcome::Ok {
                        if self.overlay_active.swap(false, std::sync::atomic::Ordering::AcqRel) {
                            (self.host.events.screen_overlay)(json!({"active": false}));
                        }
                    } else if self.overlay_active.load(std::sync::atomic::Ordering::Acquire) {
                        (self.host.events.screen_overlay)(json!({
                            "active": true,
                            "session_id": self.id,
                            "title": title,
                            "step_action": "thinking",
                        }));
                    }
                    return output;
                }
                _ => return self.runtime.call(call, control).await,
            };
            let (outcome, output) = match answer {
                Ok(output) => (records::ToolOutcome::Ok, output),
                Err(error) => (records::ToolOutcome::Error, Value::from(error)),
            };
            ToolOutput { outcome, output, images: Vec::new(), diffs: Vec::new() }
        })
    }
}

fn tool_error(reason: impl Into<String>) -> ToolOutput {
    ToolOutput {
        outcome: records::ToolOutcome::Error,
        output: json!(reason.into()),
        images: Vec::new(),
        diffs: Vec::new(),
    }
}

impl TurnTools<'_> {
    fn session(&self, call: tool_inputs::SessionCall) -> Result<Value, String> {
        let text = |error: ToolError| error.reason.to_owned();
        match call {
            tool_inputs::SessionCall::List(_) => self.host.list().map_err(text),
            tool_inputs::SessionCall::Read(input) => self
                .host
                .read_for_model(input.id.as_ref().unwrap_or(self.id), input.before_seq, input.seq)
                .map_err(text),
            tool_inputs::SessionCall::Create(input) => {
                // A conversation that session.create started cannot start another.
                if self.source == UserSource::Session {
                    return Err("a conversation started by session.create cannot create another".into());
                }
                let id = self.host.create(input.agent, None, input.title).map_err(text)?;
                self.host.start(&id, user_record(input.prompt, UserSource::Session)).map_err(text)?;
                Ok(json!({"id": id, "state": "started"}))
            }
            tool_inputs::SessionCall::Rename(input) => self.host.rename(&input.id, input.title).map_err(text),
            tool_inputs::SessionCall::Compact(input) => {
                if input.id == *self.id {
                    self.control.compact_after();
                    return Ok(json!({"state": "this conversation is summarized after this turn"}));
                }
                self.host.compact(&input.id).map_err(text)
            }
            tool_inputs::SessionCall::Stop(input) => {
                if input.id == *self.id {
                    return Err("this is your own conversation: end your reply to stop".into());
                }
                self.host.stop(&input.id).map_err(text)
            }
            tool_inputs::SessionCall::Delete(input) => {
                if input.id == *self.id {
                    return Err("this is your own conversation: it cannot delete itself".into());
                }
                self.host.delete(&input.id).map_err(text)
            }
        }
    }
}

struct SessionEvents<'a> {
    host: &'a Agent,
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
        (self.host.events.emit)(Some(self.id), seq, "delta", payload);
    }

    fn record(&self, record: &TranscriptRecord) {
        self.host.emit_record(self.id, record);
    }

    fn retry(&self, attempt: u32, delay: std::time::Duration, error: &crate::agent::provider::ProviderError) {
        let seq = lock(&self.live.transcript).next_seq();
        let payload = json!({
            "attempt": attempt,
            "delay_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "cause": error.failure.code(),
            "message": error.message,
        });
        (self.host.events.emit)(Some(self.id), seq, "retry", payload);
    }
}

/// Whether the latest model output since the latest summary came from another provider.
fn provider_switched(records: &[TranscriptRecord], provider: &str) -> bool {
    let records = crate::agent::store::effective(records);
    records
        .iter()
        .rev()
        .take_while(|record| !matches!(record.body, records::RecordBody::Summary { .. }))
        .find_map(|record| record.model.as_deref())
        .and_then(|model| model.split_once('/'))
        .is_some_and(|(previous, _)| previous != provider)
}

/// The source of the record that opened the current turn.
fn turn_source(records: &[TranscriptRecord]) -> UserSource {
    crate::agent::store::effective(records)
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            records::RecordBody::User { source, .. }
                if matches!(source, UserSource::User | UserSource::Automation | UserSource::Session) =>
            {
                Some(*source)
            }
            _ => None,
        })
        .unwrap_or(UserSource::User)
}

/// The run configuration recorded on the opening `user` record of the latest effective turn.
fn turn_opening_config(records: &[TranscriptRecord]) -> Option<records::TurnRunConfig> {
    crate::agent::store::effective(records).iter().rev().find_map(|record| match &record.body {
        records::RecordBody::User {
            source: UserSource::User | UserSource::Automation | UserSource::Session,
            config,
            ..
        } => config.clone(),
        _ => None,
    })
}

struct TitleInput {
    end_seq: u64,
    user: String,
}

struct PendingTitle(Arc<Agent>);

impl Drop for PendingTitle {
    fn drop(&mut self) {
        self.0.title_requests.fetch_sub(1, Ordering::AcqRel);
        (self.0.events.activity_changed)();
    }
}

/// Only the first conversational exchange may supply an automatic title, made from its opening
/// message alone: with the reply as well, models often answered in the reply's language.
fn first_title_input(records: &[TranscriptRecord]) -> Option<TitleInput> {
    use crate::agent::records::{RecordBody, TurnEndStatus};
    let records = crate::agent::store::effective(records);
    let end = records.last()?;
    if !matches!(end.body, RecordBody::TurnEnd { status: TurnEndStatus::Completed, error: None, .. }) {
        return None;
    }
    if records.iter().any(|record| {
        record.seq < end.seq && matches!(record.body, RecordBody::TurnEnd { status: TurnEndStatus::Completed, .. })
    }) {
        return None;
    }
    let mut openings = records.iter().filter_map(|record| match &record.body {
        RecordBody::User { text, source: UserSource::User | UserSource::Automation | UserSource::Session, .. } => {
            Some(text)
        }
        _ => None,
    });
    let user = openings.next()?.clone();
    if openings.next().is_some() {
        return None;
    }
    Some(TitleInput { end_seq: end.seq, user })
}

fn trim_title(text: &str) -> String {
    const MAX_HALF_WIDTHS: u32 = 24;
    let trim = |ch: char| {
        ch.is_whitespace() || matches!(ch, '"' | '\'' | '\u{0060}' | '\u{2018}'..='\u{201f}' | '\u{300c}'..='\u{300f}')
    };
    let line = text.trim().lines().next().unwrap_or_default().trim_matches(trim);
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

struct RunSlotGuard {
    host: Arc<Agent>,
    live: Arc<Live>,
    armed: bool,
}

impl RunSlotGuard {
    fn new(host: Arc<Agent>, live: Arc<Live>) -> Self {
        Self { host, live, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RunSlotGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut run = lock(&self.live.run);
        *lock(&self.live.running) = false;
        *run = None;
        drop(run);
        self.host.sessions_changed();
    }
}

fn not_running() -> ToolError {
    ToolError::new(ErrorCode::StaleReference, "the session has no running turn")
}

#[cfg(test)]
#[path = "turns/tests/invalid_arguments.rs"]
mod invalid_arguments_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_title_respects_half_widths_and_removes_punctuation() {
        assert_eq!(trim_title("\u{201c}\u{4efb}\u{52a1} ABC\u{3002}\u{201d}"), "\u{4efb}\u{52a1} ABC");
        assert_eq!(trim_title("abcdefghijklmnopqrstuvwxyz"), "abcdefghijklmnopqrstuvwx");
        assert_eq!(trim_title(&format!("a{}tail", "\u{ff21}".repeat(12))), format!("a{}", "\u{ff21}".repeat(11)),);
    }
}
