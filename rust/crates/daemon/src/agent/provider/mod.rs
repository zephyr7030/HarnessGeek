//! Model clients (architecture.md §4, §4.1). Each protocol turns the neutral [ChatRequest] into
//! its own request body and its own stream back into one [Completion]; retries belong to the
//! runner, which sees each failure's [Failure] class.

mod anthropic;
mod error;
mod gemini;
pub mod models;
mod openai;
mod sse;

pub(crate) use error::error_chain;
pub use error::{Failure, ProviderError};

use crate::agent::records::{ThinkingBlock, Usage};
use crate::agent::settings::{Endpoint, Protocol};
use serde_json::Value;
use std::time::{Duration, Instant};

/// How long a stream may stay silent before it counts as broken.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Enough of an error body to show its reason.
const ERROR_BODY_LIMIT: usize = 4096;
const USER_AGENT: &str = concat!("HarnessGeek/", env!("CARGO_PKG_VERSION"));
const SESSION_HEADER: &str = "x-opencode-session";

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRequest<'a> {
    /// A stable id of the conversation, sent as `x-opencode-session`: OpenCode Go routes and
    /// caches by it; other services ignore the header.
    pub session_id: &'a str,
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub thinking: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    User(Vec<Part>),
    Assistant {
        thinking: Vec<ThinkingBlock>,
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    /// The results of every call of the preceding assistant message, in call order.
    ToolResults(Vec<ToolResult>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    Image { media_type: String, data_base64: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments object, or the model's raw text when it was not valid JSON.
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub call_id: String,
    pub content: Vec<Part>,
    pub is_error: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamEvent<'a> {
    Thinking(&'a str),
    Text(&'a str),
    ToolCall { id: &'a str, name: &'a str },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Completion {
    pub thinking: Vec<ThinkingBlock>,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    pub stop: Option<StopReason>,
    pub thinking_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Other(String),
}

/// The HTTP client for model requests, using the device's pinned TLS configuration.
pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(STREAM_IDLE_TIMEOUT)
        .tls_backend_preconfigured(crate::tls::client_config().as_ref().clone())
        .build()
        .map_err(|error| format!("cannot build the HTTP client: {error}"))
}

/// One streamed model request. Deltas go to `on_event` as they arrive.
pub async fn complete(
    client: &reqwest::Client,
    endpoint: &Endpoint<'_>,
    request: &ChatRequest<'_>,
    on_event: &mut (dyn FnMut(StreamEvent<'_>) + Send),
) -> Result<Completion, ProviderError> {
    if !endpoint.model.thinking.fits(endpoint.protocol) {
        return Err(ProviderError::fatal(format!(
            "thinking style {:?} does not fit the {:?} protocol",
            endpoint.model.thinking, endpoint.protocol
        )));
    }
    let mut stream: Box<dyn ProtocolStream + Send> = match endpoint.protocol {
        Protocol::Openai => Box::new(openai::Stream::default()),
        Protocol::Anthropic => Box::new(anthropic::Stream::default()),
        Protocol::Gemini => Box::new(gemini::Stream::default()),
    };
    let builder = match endpoint.protocol {
        Protocol::Openai => client
            .post(join_url(endpoint.base_url, "chat/completions"))
            .bearer_auth(endpoint.api_key)
            .json(&openai::body(endpoint, request)),
        Protocol::Anthropic => client
            .post(join_url(endpoint.base_url, "v1/messages"))
            .header("x-api-key", endpoint.api_key)
            .header("anthropic-version", anthropic::API_VERSION)
            .json(&anthropic::body(endpoint, request)),
        Protocol::Gemini => client
            .post(format!(
                "{}?alt=sse",
                join_url(endpoint.base_url, &format!("models/{}:streamGenerateContent", endpoint.model.name))
            ))
            .header("x-goog-api-key", endpoint.api_key)
            .json(&gemini::body(endpoint, request)),
    };
    let mut response = builder
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .header(SESSION_HEADER, request.session_id)
        .send()
        .await
        .map_err(|error| error::transport(&error, Completion::default()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(response).await);
    }
    let mut decoder = sse::Decoder::default();
    let mut clock = ThinkingClock::default();
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => {
                return Err(error::transport(&error, stream.finish_partial(clock.elapsed())));
            }
        };
        for data in decoder.push(&chunk) {
            let mut sink = |event: StreamEvent<'_>| {
                clock.observe(&event);
                on_event(event);
            };
            match stream.accept(&data, &mut sink) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Done) => return stream.finish(clock.elapsed()),
                Err(mut error) => {
                    error.partial = Box::new(stream.finish_partial(clock.elapsed()));
                    return Err(error);
                }
            }
        }
    }
    if let Some(data) = decoder.finish() {
        let mut sink = |event: StreamEvent<'_>| {
            clock.observe(&event);
            on_event(event);
        };
        match stream.accept(&data, &mut sink) {
            Ok(Flow::Continue) | Ok(Flow::Done) => {}
            Err(mut error) => {
                error.partial = Box::new(stream.finish_partial(clock.elapsed()));
                return Err(error);
            }
        }
    }
    stream.finish(clock.elapsed())
}

enum Flow {
    Continue,
    Done,
}

trait ProtocolStream {
    /// One SSE `data` payload.
    fn accept(&mut self, data: &str, sink: &mut dyn FnMut(StreamEvent<'_>)) -> Result<Flow, ProviderError>;
    /// The completion of a stream that finished normally.
    fn finish(&mut self, thinking_ms: Option<u64>) -> Result<Completion, ProviderError>;
    /// What arrived before a failure.
    fn finish_partial(&mut self, thinking_ms: Option<u64>) -> Completion;
}

/// Measures thinking from its first delta to the first delta of anything else.
#[derive(Default)]
struct ThinkingClock {
    started: Option<Instant>,
    ended: Option<Instant>,
}

impl ThinkingClock {
    fn observe(&mut self, event: &StreamEvent<'_>) {
        match event {
            StreamEvent::Thinking(_) => {
                self.started.get_or_insert_with(Instant::now);
            }
            _ => {
                if self.started.is_some() {
                    self.ended.get_or_insert_with(Instant::now);
                }
            }
        }
    }

    fn elapsed(&self) -> Option<u64> {
        let started = self.started?;
        let ended = self.ended.unwrap_or_else(Instant::now);
        Some(u64::try_from(ended.duration_since(started).as_millis()).unwrap_or(u64::MAX))
    }
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{path}", base.trim_end_matches('/'))
}

async fn status_error(mut response: reqwest::Response) -> ProviderError {
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let mut body_buf = Vec::new();
    while body_buf.len() < ERROR_BODY_LIMIT {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let take = chunk.len().min(ERROR_BODY_LIMIT - body_buf.len());
                body_buf.extend_from_slice(&chunk[..take]);
            }
            _ => break,
        }
    }
    let body = body_buf.as_slice();
    let value = serde_json::from_slice::<Value>(body).ok();
    let field = |pointers: &[&str]| {
        pointers.iter().find_map(|pointer| {
            value.as_ref()?.pointer(pointer).and_then(|field| match field {
                Value::String(text) => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
        })
    };
    let reason =
        field(&["/error/message", "/message"]).unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_owned());
    let code = field(&["/error/code", "/error/type", "/code", "/type"]).unwrap_or_default();
    error::from_status(status, &headers, &code, &reason)
}

/// The text of the parts, for places that take text only.
fn parts_text(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            Part::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Tool-call arguments as the model wrote them.
fn parse_arguments(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return Value::Object(Default::default());
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}
