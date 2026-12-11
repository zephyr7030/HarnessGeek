//! One session's turns (architecture.md §4.3): request the model, run its tool calls, repeat
//! until it answers; stop, interjections, `ask_user` waits and retries. Concurrency across
//! sessions is the caller's.

use crate::agent::provider::{
    self, ChatRequest, Completion, Failure, Message, Part, ProviderError, StopReason, StreamEvent,
    ToolCall, ToolSpec,
};
use crate::agent::settings::{Endpoint, ModelSpec, Protocol};
use crate::agent::store::{Transcript, effective};
use crate::agent::{compact, context};
use crate::agent::records::{RecordBody, ThinkingBlock, ToolOutcome, TranscriptRecord, TurnEndStatus, UserSource};
use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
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
/// Retries of a failed model request (architecture.md §4.1), after opencode's schedule: the
/// wait doubles from two seconds up to a cap, shortened by up to a fifth at random.
const RETRY_LIMIT: u32 = 10;
const TIMEOUT_RETRY_LIMIT: u32 = 3;
const RETRY_FIRST_WAIT: Duration = Duration::from_secs(2);
const RETRY_WAIT_CAP: Duration = Duration::from_secs(10);
/// The longest `Retry-After` honoured.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(15 * 60);
/// Without any network the request waits on its own budget, since a phone loses signal often.
const OFFLINE_WAIT_CAP: Duration = Duration::from_secs(30);
const OFFLINE_BUDGET: Duration = Duration::from_secs(10 * 60);
/// Replies cut by the output limit that one turn continues on its own.
const CONTINUATION_LIMIT: u32 = 3;
const CONTINUE_AFTER_OUTPUT_LIMIT: &str = "Your last reply hit the output token limit and was cut off. \
Continue exactly where it stopped, without repeating what you already wrote. \
Break the remaining work into smaller pieces.";

/// How many more times a failed model request may run, and after what wait.
#[derive(Default)]
pub struct RetryBudget {
    attempts: u32,
    timeouts: u32,
    offline_attempts: u32,
    offline_waited: Duration,
}

impl RetryBudget {
    /// The wait before the next attempt, or None when this failure ends the request.
    pub fn next(&mut self, error: &ProviderError) -> Option<Duration> {
        if !error.retryable {
            return None;
        }
        if error.failure == Failure::Unreachable {
            let wait = backoff(self.offline_attempts, OFFLINE_WAIT_CAP);
            if self.offline_waited + wait > OFFLINE_BUDGET {
                return None;
            }
            self.offline_attempts += 1;
            self.offline_waited += wait;
            return Some(wait);
        }
        if error.failure == Failure::Timeout {
            if self.timeouts >= TIMEOUT_RETRY_LIMIT {
                return None;
            }
            self.timeouts += 1;
        }
        if self.attempts >= RETRY_LIMIT {
            return None;
        }
        let mut wait = jitter(backoff(self.attempts, RETRY_WAIT_CAP));
        if let Some(after) = error.retry_after {
            wait = wait.max(after.min(RETRY_AFTER_CAP));
        }
        self.attempts += 1;
        Some(wait)
    }

    /// Attempts made so far, counting both budgets.
    pub fn attempts(&self) -> u32 {
        self.attempts + self.offline_attempts
    }
}

fn backoff(attempt: u32, cap: Duration) -> Duration {
    RETRY_FIRST_WAIT
        .saturating_mul(1 << attempt.min(16))
        .min(cap)
}

/// Up to a fifth off, so sessions that failed together do not retry together.
fn jitter(wait: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() % 1000;
    wait.mul_f64(1.0 - random as f64 / 5000.0)
}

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
    pub diffs: Vec<(String, crate::agent::records::FileChange)>,
}

pub trait Tools: Send + Sync {
    /// Runs one call. A stop (`control`) ends it at a point where its effect is known: what
    /// was already handed to the Runtime finishes and is reported as it happened, a running
    /// task is cancelled.
    fn call<'a>(&'a self, call: &'a ToolCall, control: &'a Control) -> BoxFuture<'a, ToolOutput>;
}

/// What the App is told while a turn runs.
pub trait Events: Send + Sync {
    fn delta(&self, event: &StreamEvent<'_>);
    fn record(&self, record: &TranscriptRecord);
    /// A model request failed and runs again after `delay`; what it streamed is dropped.
    fn retry(&self, _attempt: u32, _delay: Duration, _error: &ProviderError) {}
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

/// One interjection queued while a turn is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interjection {
    pub text: String,
    pub attachments: Vec<String>,
}

/// Stop, interjections and an early answer, from outside the running turn. What is still
/// pending when the turn ends is the caller's to take ([Control::take_pending]).
#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
    notify: Notify,
    interjections: Mutex<Vec<Interjection>>,
    answer: Mutex<Option<String>>,
    compact_after: AtomicBool,
}

impl Control {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Joins the turn before its next model request.
    pub fn interject(&self, text: String, attachments: Vec<String>) {
        lock(&self.interjections).push(Interjection { text, attachments });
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
    pub fn take_pending(&self) -> (Vec<Interjection>, Option<String>) {
        (
            std::mem::take(&mut *lock(&self.interjections)),
            lock(&self.answer).take(),
        )
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub async fn wait_stop(&self) {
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
    fn append(&self, model: Option<&str>, body: RecordBody) -> Result<(), ToolError> {
        let mut transcript = lock(self.transcript);
        let record = transcript.append(now_ms(), model.map(str::to_owned), body)?;
        self.events.record(record);
        Ok(())
    }

    fn end(&self, status: TurnEndStatus, error: Option<String>) -> Result<(), ToolError> {
        self.end_with(status, error, None)
    }

    fn end_with(
        &self,
        status: TurnEndStatus,
        error: Option<String>,
        cause: Option<Failure>,
    ) -> Result<(), ToolError> {
        let cause = cause.map(|failure| failure.code().to_owned());
        self.append(
            None,
            RecordBody::TurnEnd {
                status,
                error,
                cause,
            },
        )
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
) -> Result<TurnOutcome, ToolError> {
    let model_ref = Some(setup.model_ref.as_str());
    // A request the model refused as too long gets one fallback summary and one more try.
    let mut summarize_now = false;
    let mut overflow_retried = false;
    let mut continuations = 0;
    loop {
        let interjections = std::mem::take(&mut *lock(&session.control.interjections));
        for item in interjections {
            session.append(
                None,
                user_record_with(item.text, item.attachments, UserSource::Interjection),
            )?;
        }
        if session.control.stopped() {
            session.end(TurnEndStatus::Stopped, None)?;
            return Ok(TurnOutcome::Stopped);
        }
        let force = std::mem::take(&mut summarize_now);
        let cleared = match compact_if_needed(session, setup, summary_model, force).await? {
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
            Requested::Failed(error)
                if error.failure == Failure::ContextOverflow && !overflow_retried =>
            {
                overflow_retried = true;
                summarize_now = true;
                continue;
            }
            Requested::Failed(error) => {
                session.end_with(
                    TurnEndStatus::Failed,
                    Some(error.message.clone()),
                    Some(error.failure),
                )?;
                return Ok(TurnOutcome::Failed(error.message));
            }
        };
        overflow_retried = false;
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
            // A question is kept in the contract's shape, which the App reads it from.
            let arguments = match asked_question(call) {
                Some(input) if call.name == ASK_USER => {
                    json!({"action": "ask", "input": input})
                }
                _ => call.arguments.clone(),
            };
            session.append(
                model_ref,
                RecordBody::ToolCall {
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    arguments,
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
            let cut = completion.stop == Some(StopReason::MaxTokens);
            if cut && continuations < CONTINUATION_LIMIT {
                continuations += 1;
                session.append(
                    None,
                    user_record(
                        CONTINUE_AFTER_OUTPUT_LIMIT.to_owned(),
                        UserSource::Continuation,
                    ),
                )?;
                continue;
            }
            let error = cut.then(|| "the reply reached the maximum output length".to_owned());
            session.end(TurnEndStatus::Completed, error)?;
            return Ok(TurnOutcome::Completed);
        }
        let mut waiting = None;
        for call in &completion.tool_calls {
            // The agent's tool list binds what runs, not only what the model is shown.
            let enabled = setup.tools.iter().any(|spec| spec.name == call.name);
            // Arguments that are not a JSON object never run: most often the reply hit the output
            // limit inside the call and its JSON is cut off.
            let malformed = !call.arguments.is_object();
            let unasked = call.name == ASK_USER && asked_question(call).is_none();
            // One question at a time: an answer names the call it answers, and the App shows
            // one card to answer.
            if call.name == ASK_USER
                && setup.can_ask
                && enabled
                && !malformed
                && !unasked
                && waiting.is_none()
            {
                waiting = Some(call.id.clone());
                continue;
            }
            let output = if !enabled {
                error_output(&format!("{} is not one of this agent's tools", call.name))
            } else if malformed {
                error_output(if completion.stop == Some(StopReason::MaxTokens) {
                    "the reply reached the maximum output length inside this call, so its arguments are cut off; make the call again, much shorter"
                } else {
                    "the arguments are not a JSON object; make the call again with valid JSON"
                })
            } else if unasked {
                error_output(
                    "ask_user needs a non-empty question and at most 6 short options; nothing was asked, make the call again",
                )
            } else if call.name == ASK_USER && setup.can_ask {
                error_output(
                    "only one ask_user per reply: this question was not shown; ask it after the user answers the first",
                )
            } else if call.name == ASK_USER {
                error_output(
                    "ask_user is not available in automation runs; stop and explain why instead",
                )
            } else if session.control.stopped() {
                cancelled_output()
            } else {
                tools.call(call, session.control).await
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
                        config: None,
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
    force: bool,
) -> Result<Result<u64, String>, ToolError> {
    let thresholds = &setup.thresholds;
    let (cleared, pending) = {
        let transcript = lock(session.transcript);
        let records = transcript.records();
        let cleared = compact::cleared_through(records, thresholds);
        let over = force
            || compact::estimated_input(records, &setup.system, cleared)
                >= thresholds.summary_trigger;
        let pending = over
            .then(|| compact::fallback_boundary(records, thresholds.summary_keep))
            .flatten()
            .map(|(first, last)| (first, last, compact::render(records, last)));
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
    Failed(ProviderError),
}

/// One model request with its retries. Output of an attempt that is retried is dropped; output
/// that arrived before the final failure or a stop is recorded incomplete: shown, never sent to
/// a model.
async fn request_model(
    session: &Session<'_>,
    setup: &TurnSetup,
    model: &dyn Model,
    messages: &[Message],
) -> Result<Requested, ToolError> {
    let model_ref = Some(setup.model_ref.as_str());
    let mut budget = RetryBudget::default();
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
        let Some(wait) = budget.next(&error) else {
            record_partial(session, model_ref, &error.partial)?;
            return Ok(Requested::Failed(error));
        };
        session.events.retry(budget.attempts(), wait, &error);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = session.control.wait_stop() => return Ok(Requested::Stopped),
        }
    }
}

fn record_partial(
    session: &Session<'_>,
    model_ref: Option<&str>,
    partial: &Completion,
) -> Result<(), ToolError> {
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

/// The question one `ask_user` call asks, read as the contract reads it, the model's lenient
/// shapes included. A call that names no question asks nothing.
pub fn asked_question(call: &ToolCall) -> Option<crate::agent::tool_inputs::AskUserInput> {
    match crate::agent::tools::parse_call::<crate::agent::tool_inputs::AskUserCall>(call) {
        Ok(crate::agent::tool_inputs::AskUserCall::Ask(input)) if !input.question.trim().is_empty() => Some(input),
        _ => None,
    }
}

/// The question open now: an asked `ask_user` call no answer or result closed yet, whether or
/// not the turn has stopped to wait for it.
pub fn open_question(records: &[TranscriptRecord]) -> Option<String> {
    let (_, open_calls) = open_calls(records);
    open_calls
        .into_iter()
        .find(|(_, asks)| *asks)
        .map(|(id, _)| id)
}

pub fn session_state(records: &[TranscriptRecord]) -> SessionState {
    let (turn_open, open_calls) = open_calls(records);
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

/// Whether a turn is open, and its calls no result closed yet, each with whether it asks.
fn open_calls(records: &[TranscriptRecord]) -> (bool, Vec<(String, bool)>) {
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
            // A question whose arguments were cut off or ask nothing was never asked: it is an
            // open call like any other, which recovery cancels.
            RecordBody::ToolCall {
                call_id,
                tool,
                arguments,
            } => {
                let asked = tool == ASK_USER
                    && asked_question(&ToolCall {
                        id: call_id.clone(),
                        name: tool.clone(),
                        arguments: arguments.clone(),
                    })
                    .is_some();
                open_calls.push((call_id.clone(), asked));
            }
            RecordBody::ToolResult { call_id, .. } => open_calls.retain(|(id, _)| id != call_id),
            RecordBody::TurnEnd { .. } => {
                turn_open = false;
                open_calls.clear();
            }
            _ => {}
        }
    }
    (turn_open, open_calls)
}

/// Makes a loaded transcript valid again after the process ended mid-turn: open calls get a
/// cancelled result and the turn ends interrupted, unless it was waiting for an answer
/// (architecture.md §4.2).
pub fn recover(transcript: &mut Transcript) -> Result<SessionState, ToolError> {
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
                    cause: None,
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
) -> Result<RecordBody, ToolError> {
    match session_state(session_records) {
        SessionState::Waiting { call_id } => Ok(RecordBody::User {
            text,
            attachments: Vec::new(),
            source: UserSource::Answer,
            answers_call: Some(call_id),
            config: None,
        }),
        _ => Err(ToolError::new(
            ErrorCode::StaleReference,
            "the session is not waiting for an answer",
        )),
    }
}

pub fn user_record(text: String, source: UserSource) -> RecordBody {
    user_record_with(text, Vec::new(), source)
}

pub fn user_record_with(text: String, attachments: Vec<String>, source: UserSource) -> RecordBody {
    RecordBody::User {
        text,
        attachments,
        source,
        answers_call: None,
        config: None,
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

pub fn cancelled_output() -> ToolOutput {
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
