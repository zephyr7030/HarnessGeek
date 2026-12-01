//! One session's turns (architecture.md §4.3): request the model, run its tool calls, repeat
//! until it answers; stop, interjections, `ask_user` waits and retries. Concurrency across
//! sessions is the caller's.

use crate::provider::{
    self, ChatRequest, Completion, ErrorKind, Message, Part, ProviderError, StopReason,
    StreamEvent, ToolCall, ToolSpec,
};
use crate::settings::{Endpoint, ModelSpec, Protocol};
use crate::store::{Transcript, effective};
use crate::{compact, context};
use contract::{
    ErrorCode, RecordBody, ThinkingBlock, ToolOutcome, TranscriptRecord, TurnEndStatus, UserSource,
};
use domain::DomainError;
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const ASK_USER: &str = "ask_user";
/// Waits before the retries of a failed model request (architecture.md §4.1).
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

pub trait Model: Send + Sync {
    fn complete<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_event: &'a mut (dyn FnMut(StreamEvent<'_>) + Send),
    ) -> BoxFuture<'a, Result<Completion, ProviderError>>;
}

pub struct ToolOutput {
    pub outcome: ToolOutcome,
    pub output: Value,
    /// Blob names already written under the session's `blobs/`.
    pub images: Vec<String>,
    /// File changes the call made, recorded after its result (architecture.md §4.6).
    pub diffs: Vec<(String, contract::FileChange)>,
}

pub trait Tools: Send + Sync {
    fn call<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, ToolOutput>;
}

/// What the App is told while a turn runs.
pub trait Events: Send + Sync {
    fn delta(&self, event: &StreamEvent<'_>);
    fn record(&self, record: &TranscriptRecord);
}

/// A model reached over HTTP.
#[derive(Clone)]
pub struct HttpModel {
    pub client: reqwest::Client,
    pub protocol: Protocol,
    pub base_url: String,
    pub api_key: String,
    pub spec: ModelSpec,
}

impl Model for HttpModel {
    fn complete<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_event: &'a mut (dyn FnMut(StreamEvent<'_>) + Send),
    ) -> BoxFuture<'a, Result<Completion, ProviderError>> {
        Box::pin(async move {
            let endpoint = Endpoint {
                protocol: self.protocol,
                base_url: &self.base_url,
                api_key: &self.api_key,
                model: &self.spec,
            };
            provider::complete(&self.client, &endpoint, &request, on_event).await
        })
    }
}

/// Stop, interjections and an early answer, from outside the running turn. What is still
/// pending when the turn ends is the caller's to take ([Control::take_pending]).
#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
    notify: Notify,
    interjections: Mutex<Vec<String>>,
    answer: Mutex<Option<String>>,
    compact_after: AtomicBool,
}

impl Control {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Joins the turn before its next model request.
    pub fn interject(&self, text: String) {
        lock(&self.interjections).push(text);
    }

    /// Answers this turn's `ask_user` call, possibly before the turn reaches it.
    pub fn answer(&self, text: String) {
        *lock(&self.answer) = Some(text);
    }

    /// Asks for a full summary once this turn has ended (`session.compact` on itself).
    pub fn compact_after(&self) {
        self.compact_after.store(true, Ordering::Release);
    }

    /// Whether a summary was asked for, clearing the request.
    pub fn take_compact_after(&self) -> bool {
        self.compact_after.swap(false, Ordering::AcqRel)
    }

    /// Interjections and the answer the turn did not take before it ended.
    pub fn take_pending(&self) -> (Vec<String>, Option<String>) {
        (
            std::mem::take(&mut *lock(&self.interjections)),
            lock(&self.answer).take(),
        )
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    async fn wait_stop(&self) {
        loop {
            let notified = self.notify.notified();
            if self.stopped() {
                return;
            }
            notified.await;
        }
    }
}

/// Everything one turn reads; fixed for the turn (architecture.md §4.1: switches apply at
/// the next turn).
pub struct TurnSetup {
    pub system: String,
    pub tools: Vec<ToolSpec>,
    pub thinking: bool,
    /// The variable environment summary, attached to the latest user message (agent.md §2.1).
    pub tail: String,
    /// `provider/model`, recorded on what the model produces.
    pub model_ref: String,
    /// False for automation runs (architecture.md §4.7).
    pub can_ask: bool,
    pub thresholds: compact::Thresholds,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TurnOutcome {
    Completed,
    Waiting { call_id: String },
    Stopped,
    Failed(String),
}

pub struct Session<'a> {
    pub id: &'a str,
    pub transcript: &'a Mutex<Transcript>,
    pub resolve: &'a (dyn Fn(&str) -> Part + Sync),
    pub events: &'a dyn Events,
    pub control: &'a Control,
}

impl Session<'_> {
    fn append(&self, model: Option<&str>, body: RecordBody) -> Result<(), DomainError> {
        let mut transcript = lock(self.transcript);
        let record = transcript.append(now_ms(), model.map(str::to_owned), body)?;
        self.events.record(record);
        Ok(())
    }

    fn end(&self, status: TurnEndStatus, error: Option<String>) -> Result<(), DomainError> {
        self.append(None, RecordBody::TurnEnd { status, error })
    }
}

/// Runs the session's turn from wherever its transcript stands until it ends or waits.
/// The caller has appended the message that starts it (or the answer that resumes it).
pub async fn run_turn(
    session: &Session<'_>,
    setup: &TurnSetup,
    model: &dyn Model,
    summary_model: &dyn Model,
    tools: &dyn Tools,
) -> Result<TurnOutcome, DomainError> {
    let model_ref = Some(setup.model_ref.as_str());
    loop {
        let interjections = std::mem::take(&mut *lock(&session.control.interjections));
        for text in interjections {
            session.append(None, user_record(text, UserSource::Interjection))?;
        }
        if session.control.stopped() {
            session.end(TurnEndStatus::Stopped, None)?;
            return Ok(TurnOutcome::Stopped);
        }
        let cleared = match compact_if_needed(session, setup, summary_model).await? {
            Ok(cleared) => cleared,
            Err(message) => {
                session.end(TurnEndStatus::Failed, Some(message.clone()))?;
                return Ok(TurnOutcome::Failed(message));
            }
        };
        if session.control.stopped() {
            session.end(TurnEndStatus::Stopped, None)?;
            return Ok(TurnOutcome::Stopped);
        }
        let mut messages =
            context::messages(lock(session.transcript).records(), session.resolve, cleared)?;
        attach_tail(&mut messages, &setup.tail);
        let completion = match request_model(session, setup, model, &messages).await? {
            Requested::Done(completion) => completion,
            Requested::Stopped => {
                session.end(TurnEndStatus::Stopped, None)?;
                return Ok(TurnOutcome::Stopped);
            }
            Requested::Failed(message) => {
                session.end(TurnEndStatus::Failed, Some(message.clone()))?;
                return Ok(TurnOutcome::Failed(message));
            }
        };
        session.append(
            model_ref,
            RecordBody::Assistant {
                thinking: completion.thinking,
                text: completion.text,
                complete: true,
                thinking_ms: completion.thinking_ms,
                usage: completion.usage,
            },
        )?;
        for call in &completion.tool_calls {
            session.append(
                model_ref,
                RecordBody::ToolCall {
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    arguments: call.arguments.clone(),
                },
            )?;
        }
        if completion.tool_calls.is_empty() {
            if completion.stop == Some(StopReason::Refusal) {
                let message = "the model declined to answer".to_owned();
                session.end(TurnEndStatus::Failed, Some(message.clone()))?;
                return Ok(TurnOutcome::Failed(message));
            }
            if !lock(&session.control.interjections).is_empty() {
                continue;
            }
            let error = (completion.stop == Some(StopReason::MaxTokens))
                .then(|| "the reply reached the maximum output length".to_owned());
            session.end(TurnEndStatus::Completed, error)?;
            return Ok(TurnOutcome::Completed);
        }
        let mut waiting = None;
        for call in &completion.tool_calls {
            if call.name == ASK_USER && setup.can_ask {
                waiting = Some(call.id.clone());
                continue;
            }
            let output = if call.name == ASK_USER {
                error_output(
                    "ask_user is not available in automation runs; stop and explain why instead",
                )
            } else if session.control.stopped() {
                cancelled_output()
            } else {
                tokio::select! {
                    output = tools.call(call) => output,
                    () = session.control.wait_stop() => cancelled_output(),
                }
            };
            session.append(
                None,
                RecordBody::ToolResult {
                    call_id: call.id.clone(),
                    outcome: output.outcome,
                    output: output.output,
                    images: output.images,
                },
            )?;
            for (path, change) in output.diffs {
                session.append(
                    None,
                    RecordBody::Diff {
                        call_id: call.id.clone(),
                        path,
                        change,
                    },
                )?;
            }
        }
        if let Some(call_id) = waiting {
            if session.control.stopped() {
                session.append(None, cancelled_result(&call_id))?;
                session.end(TurnEndStatus::Stopped, None)?;
                return Ok(TurnOutcome::Stopped);
            }
            if let Some(text) = lock(&session.control.answer).take() {
                session.append(
                    None,
                    RecordBody::User {
                        text,
                        attachments: Vec::new(),
                        source: UserSource::Answer,
                        answers_call: Some(call_id),
                    },
                )?;
                continue;
            }
            return Ok(TurnOutcome::Waiting { call_id });
        }
    }
}

/// The cleared-results watermark for the next request, after a fallback summary when the
/// context is still over its trigger (agent.md §6). The inner error is a failed summary.
async fn compact_if_needed(
    session: &Session<'_>,
    setup: &TurnSetup,
    summary_model: &dyn Model,
) -> Result<Result<u64, String>, DomainError> {
    let thresholds = &setup.thresholds;
    let (cleared, pending) = {
        let transcript = lock(session.transcript);
        let records = transcript.records();
        let cleared = compact::cleared_through(records, thresholds);
        let over =
            compact::estimated_input(records, &setup.system, cleared) >= thresholds.summary_trigger;
        let pending = over
            .then(|| compact::fallback_boundary(records, thresholds.summary_keep))
            .flatten()
            .map(|(first, last)| (first, last, compact::render(records, first, last)));
        (cleared, pending)
    };
    let Some((first_seq, last_seq, text)) = pending else {
        return Ok(Ok(cleared));
    };
    let summary = tokio::select! {
        summary = compact::summarize(summary_model, session.id, &text, thresholds.summary_trigger) => summary,
        () = session.control.wait_stop() => return Ok(Ok(cleared)),
    };
    match summary {
        Ok(text) => {
            session.append(
                None,
                RecordBody::Summary {
                    text,
                    first_seq,
                    last_seq,
                },
            )?;
            Ok(Ok(compact::cleared_through(
                lock(session.transcript).records(),
                thresholds,
            )))
        }
        Err(message) => Ok(Err(message)),
    }
}

enum Requested {
    Done(Completion),
    Stopped,
    Failed(String),
}

/// One model request with its retries. Output that arrived before a failure or a stop is
/// recorded incomplete: shown, never sent to a model.
async fn request_model(
    session: &Session<'_>,
    setup: &TurnSetup,
    model: &dyn Model,
    messages: &[Message],
) -> Result<Requested, DomainError> {
    let model_ref = Some(setup.model_ref.as_str());
    let mut attempt = 0;
    loop {
        let mut partial = Completion::default();
        let result = {
            let mut sink = |event: StreamEvent<'_>| {
                match &event {
                    StreamEvent::Thinking(text) => match partial.thinking.last_mut() {
                        Some(ThinkingBlock::Thinking { text: buffer, .. }) => buffer.push_str(text),
                        _ => partial.thinking.push(ThinkingBlock::Thinking {
                            text: (*text).to_owned(),
                            signature: None,
                        }),
                    },
                    StreamEvent::Text(text) => partial.text.push_str(text),
                    StreamEvent::ToolCall { .. } => {}
                }
                session.events.delta(&event);
            };
            let request = ChatRequest {
                session_id: session.id,
                system: &setup.system,
                messages,
                tools: &setup.tools,
                thinking: setup.thinking,
            };
            tokio::select! {
                result = model.complete(request, &mut sink) => Some(result),
                () = session.control.wait_stop() => None,
            }
        };
        let error = match result {
            Some(Ok(completion)) => return Ok(Requested::Done(completion)),
            Some(Err(error)) => error,
            None => {
                record_partial(session, model_ref, &partial)?;
                return Ok(Requested::Stopped);
            }
        };
        record_partial(session, model_ref, &error.partial)?;
        let retry_after = match error.kind {
            ErrorKind::Retryable { retry_after } if attempt < RETRY_DELAYS.len() => {
                retry_after.unwrap_or(RETRY_DELAYS[attempt])
            }
            _ => return Ok(Requested::Failed(error.message)),
        };
        attempt += 1;
        tokio::select! {
            () = tokio::time::sleep(retry_after) => {}
            () = session.control.wait_stop() => return Ok(Requested::Stopped),
        }
    }
}

fn record_partial(
    session: &Session<'_>,
    model_ref: Option<&str>,
    partial: &Completion,
) -> Result<(), DomainError> {
    if partial.text.is_empty() && partial.thinking.is_empty() {
        return Ok(());
    }
    session.append(
        model_ref,
        RecordBody::Assistant {
            thinking: partial.thinking.clone(),
            text: partial.text.clone(),
            complete: false,
            thinking_ms: partial.thinking_ms,
            usage: None,
        },
    )
}

/// Appends the tail to the latest user message, or as one of its own after tool results.
fn attach_tail(messages: &mut Vec<Message>, tail: &str) {
    if tail.is_empty() {
        return;
    }
    let part = Part::Text(tail.to_owned());
    match messages.iter_mut().rev().find_map(|message| match message {
        Message::User(parts) => Some(parts),
        _ => None,
    }) {
        Some(parts) => parts.push(part),
        None => messages.push(Message::User(vec![part])),
    }
}

/// Where a session stands, from its transcript alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionState {
    Idle,
    Waiting {
        call_id: String,
    },
    /// A turn that neither ended nor waits: the process ended under it.
    Interrupted {
        open_calls: Vec<String>,
    },
}

pub fn session_state(records: &[TranscriptRecord]) -> SessionState {
    let mut turn_open = false;
    let mut open_calls: Vec<(String, bool)> = Vec::new();
    for record in effective(records) {
        match &record.body {
            RecordBody::User {
                source: UserSource::Answer,
                answers_call,
                ..
            } => open_calls.retain(|(id, _)| Some(id) != answers_call.as_ref()),
            RecordBody::User {
                source: UserSource::Interjection,
                ..
            } => {}
            RecordBody::User { .. } => turn_open = true,
            RecordBody::ToolCall { call_id, tool, .. } => {
                open_calls.push((call_id.clone(), tool == ASK_USER));
            }
            RecordBody::ToolResult { call_id, .. } => open_calls.retain(|(id, _)| id != call_id),
            RecordBody::TurnEnd { .. } => {
                turn_open = false;
                open_calls.clear();
            }
            _ => {}
        }
    }
    let waiting = open_calls
        .iter()
        .find(|(_, asks)| *asks)
        .map(|(id, _)| id.clone());
    let others: Vec<String> = open_calls
        .into_iter()
        .filter(|(_, asks)| !asks)
        .map(|(id, _)| id)
        .collect();
    match waiting {
        Some(call_id) if others.is_empty() => SessionState::Waiting { call_id },
        _ if turn_open || !others.is_empty() => SessionState::Interrupted { open_calls: others },
        _ => SessionState::Idle,
    }
}

/// Makes a loaded transcript valid again after the process ended mid-turn: open calls get a
/// cancelled result and the turn ends interrupted, unless it was waiting for an answer
/// (architecture.md §4.2).
pub fn recover(transcript: &mut Transcript) -> Result<SessionState, DomainError> {
    if let SessionState::Interrupted { open_calls } = session_state(transcript.records()) {
        for call_id in open_calls {
            transcript.append(now_ms(), None, cancelled_result(&call_id))?;
        }
        if let SessionState::Interrupted { .. } = session_state(transcript.records()) {
            transcript.append(
                now_ms(),
                None,
                RecordBody::TurnEnd {
                    status: TurnEndStatus::Interrupted,
                    error: None,
                },
            )?;
        }
    }
    Ok(session_state(transcript.records()))
}

/// The record that answers a waiting `ask_user` call.
pub fn answer_record(
    session_records: &[TranscriptRecord],
    text: String,
) -> Result<RecordBody, DomainError> {
    match session_state(session_records) {
        SessionState::Waiting { call_id } => Ok(RecordBody::User {
            text,
            attachments: Vec::new(),
            source: UserSource::Answer,
            answers_call: Some(call_id),
        }),
        _ => Err(DomainError::new(
            ErrorCode::StaleReference,
            "the session is not waiting for an answer",
        )),
    }
}

pub fn user_record(text: String, source: UserSource) -> RecordBody {
    RecordBody::User {
        text,
        attachments: Vec::new(),
        source,
        answers_call: None,
    }
}

fn cancelled_result(call_id: &str) -> RecordBody {
    let output = cancelled_output();
    RecordBody::ToolResult {
        call_id: call_id.to_owned(),
        outcome: output.outcome,
        output: output.output,
        images: output.images,
    }
}

fn cancelled_output() -> ToolOutput {
    ToolOutput {
        outcome: ToolOutcome::Cancelled,
        output: json!("cancelled before it finished"),
        images: Vec::new(),
        diffs: Vec::new(),
    }
}

fn error_output(message: &str) -> ToolOutput {
    ToolOutput {
        outcome: ToolOutcome::Error,
        output: json!(message),
        images: Vec::new(),
        diffs: Vec::new(),
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
