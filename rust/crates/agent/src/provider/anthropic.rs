//! Anthropic Messages.

use super::{
    ChatRequest, Completion, ErrorKind, Flow, Message, Part, ProtocolStream, ProviderError,
    StopReason, StreamEvent, ToolCall, parse_arguments,
};
use crate::settings::{Endpoint, ThinkingStyle};
use contract::{ThinkingBlock, Usage};
use serde_json::{Value, json};

pub const API_VERSION: &str = "2023-06-01";
/// The API's floor for `budget_tokens`.
const MIN_THINKING_BUDGET: u64 = 1024;

pub fn body(endpoint: &Endpoint<'_>, request: &ChatRequest<'_>) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    for message in request.messages {
        let (role, blocks) = match message {
            Message::User(parts) => ("user", parts.iter().map(part_block).collect::<Vec<_>>()),
            Message::Assistant {
                thinking,
                text,
                tool_calls,
            } => {
                let mut blocks = Vec::new();
                for block in thinking {
                    match block {
                        // Only signed blocks came from this protocol; others cannot be replayed.
                        ThinkingBlock::Thinking {
                            text,
                            signature: Some(signature),
                        } => blocks.push(
                            json!({"type": "thinking", "thinking": text, "signature": signature}),
                        ),
                        ThinkingBlock::Thinking {
                            signature: None, ..
                        } => {}
                        ThinkingBlock::Redacted { data } => {
                            blocks.push(json!({"type": "redacted_thinking", "data": data}));
                        }
                    }
                }
                if !text.is_empty() {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                for call in tool_calls {
                    let input = match &call.arguments {
                        Value::Object(_) => call.arguments.clone(),
                        _ => json!({}),
                    };
                    blocks.push(json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input}));
                }
                ("assistant", blocks)
            }
            Message::ToolResults(results) => (
                "user",
                results
                    .iter()
                    .map(|result| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": result.call_id,
                            "content": result.content.iter().map(part_block).collect::<Vec<_>>(),
                            "is_error": result.is_error,
                        })
                    })
                    .collect(),
            ),
        };
        // Tool results and an interjection after them form one user turn.
        match messages.last_mut() {
            Some(last) if last["role"] == role => {
                last["content"]
                    .as_array_mut()
                    .expect("content is an array")
                    .extend(blocks);
            }
            _ => messages.push(json!({"role": role, "content": blocks})),
        }
    }
    // The cache breakpoint moves with the conversation's end, so each request reads the last.
    if let Some(block) = messages
        .last_mut()
        .and_then(|message| message["content"].as_array_mut())
        .and_then(|blocks| blocks.last_mut())
    {
        block["cache_control"] = json!({"type": "ephemeral"});
    }
    let model = endpoint.model;
    let mut body = json!({
        "model": model.name,
        "max_tokens": model.max_output,
        "stream": true,
        "system": [{"type": "text", "text": request.system, "cache_control": {"type": "ephemeral"}}],
        "messages": messages,
    });
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| json!({"name": tool.name, "description": tool.description, "input_schema": tool.input_schema}))
            .collect();
    }
    match (model.thinking, request.thinking) {
        (ThinkingStyle::Adaptive, true) => {
            body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
        }
        (ThinkingStyle::Adaptive, false) => body["output_config"] = json!({"effort": "low"}),
        (ThinkingStyle::BudgetTokens, true) => {
            let budget = (model.max_output / 2).max(MIN_THINKING_BUDGET);
            body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
        }
        _ => {}
    }
    body
}

fn part_block(part: &Part) -> Value {
    match part {
        Part::Text(text) => json!({"type": "text", "text": text}),
        Part::Image {
            media_type,
            data_base64,
        } => {
            json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data_base64}})
        }
    }
}

enum Block {
    Text(String),
    Thinking {
        text: String,
        signature: String,
    },
    Redacted(String),
    ToolUse {
        id: String,
        name: String,
        json: String,
    },
}

#[derive(Default)]
pub struct Stream {
    blocks: Vec<Block>,
    usage: Usage,
    stop: Option<String>,
    started: bool,
}

impl Stream {
    fn completion(&mut self, thinking_ms: Option<u64>) -> Completion {
        let mut completion = Completion {
            usage: self.started.then_some(self.usage),
            stop: self.stop.as_deref().map(|reason| match reason {
                "end_turn" | "stop_sequence" => StopReason::EndTurn,
                "tool_use" => StopReason::ToolUse,
                "max_tokens" => StopReason::MaxTokens,
                "refusal" => StopReason::Refusal,
                other => StopReason::Other(other.to_owned()),
            }),
            thinking_ms,
            ..Completion::default()
        };
        for block in self.blocks.drain(..) {
            match block {
                Block::Text(text) => completion.text.push_str(&text),
                Block::Thinking { text, signature } => {
                    completion.thinking.push(ThinkingBlock::Thinking {
                        text,
                        signature: (!signature.is_empty()).then_some(signature),
                    });
                }
                Block::Redacted(data) => completion.thinking.push(ThinkingBlock::Redacted { data }),
                Block::ToolUse { id, name, json } => completion.tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments: parse_arguments(&json),
                }),
            }
        }
        completion
    }

    fn block(&mut self, event: &Value) -> Result<&mut Block, ProviderError> {
        event["index"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.blocks.get_mut(index))
            .ok_or_else(|| ProviderError::fatal("the model stream referenced an unknown block"))
    }
}

fn count(usage: &Value, key: &str) -> u64 {
    usage[key].as_u64().unwrap_or(0)
}

impl ProtocolStream for Stream {
    fn accept(
        &mut self,
        data: &str,
        sink: &mut dyn FnMut(StreamEvent<'_>),
    ) -> Result<Flow, ProviderError> {
        let event: Value = serde_json::from_str(data)
            .map_err(|_| ProviderError::fatal("the model stream sent invalid JSON"))?;
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                let usage = &event["message"]["usage"];
                let cache_read = count(usage, "cache_read_input_tokens");
                self.usage = Usage {
                    input_tokens: count(usage, "input_tokens")
                        + cache_read
                        + count(usage, "cache_creation_input_tokens"),
                    output_tokens: count(usage, "output_tokens"),
                    cache_read_tokens: cache_read,
                };
                self.started = true;
            }
            "content_block_start" => {
                let index = event["index"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok());
                if index != Some(self.blocks.len()) {
                    return Err(ProviderError::fatal(
                        "the model stream started a block out of order",
                    ));
                }
                let block = &event["content_block"];
                let text = |key: &str| block[key].as_str().unwrap_or_default().to_owned();
                let started = match block["type"].as_str().unwrap_or_default() {
                    "text" => Block::Text(text("text")),
                    "thinking" => Block::Thinking {
                        text: text("thinking"),
                        signature: text("signature"),
                    },
                    "redacted_thinking" => Block::Redacted(text("data")),
                    "tool_use" => Block::ToolUse {
                        id: text("id"),
                        name: text("name"),
                        json: String::new(),
                    },
                    other => {
                        return Err(ProviderError::fatal(format!(
                            "the model stream sent an unsupported block type {other:?}"
                        )));
                    }
                };
                if let Block::ToolUse { id, name, .. } = &started {
                    sink(StreamEvent::ToolCall { id, name });
                }
                self.blocks.push(started);
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let piece = |key: &str| delta[key].as_str().unwrap_or_default();
                match (
                    delta["type"].as_str().unwrap_or_default(),
                    self.block(&event)?,
                ) {
                    ("text_delta", Block::Text(text)) => {
                        sink(StreamEvent::Text(piece("text")));
                        text.push_str(piece("text"));
                    }
                    ("thinking_delta", Block::Thinking { text, .. }) => {
                        sink(StreamEvent::Thinking(piece("thinking")));
                        text.push_str(piece("thinking"));
                    }
                    ("signature_delta", Block::Thinking { signature, .. }) => {
                        signature.push_str(piece("signature"));
                    }
                    ("input_json_delta", Block::ToolUse { json, .. }) => {
                        json.push_str(piece("partial_json"));
                    }
                    (kind, _) => {
                        return Err(ProviderError::fatal(format!(
                            "the model stream sent a {kind:?} delta to the wrong block"
                        )));
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop = Some(reason.to_owned());
                }
                if let Some(output) = event["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = output;
                }
            }
            "message_stop" => return Ok(Flow::Done),
            "error" => {
                let error = &event["error"];
                let kind = error["type"].as_str().unwrap_or_default();
                let message = error["message"].as_str().unwrap_or(kind);
                let retryable =
                    matches!(kind, "overloaded_error" | "api_error" | "rate_limit_error");
                return Err(ProviderError {
                    kind: if retryable {
                        ErrorKind::Retryable { retry_after: None }
                    } else {
                        ErrorKind::Fatal
                    },
                    message: format!("model stream error: {message}"),
                    partial: Box::default(),
                });
            }
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn finish(&mut self, thinking_ms: Option<u64>) -> Result<Completion, ProviderError> {
        if self.stop.is_none() {
            return Err(ProviderError::retryable(
                "the model stream ended without a stop reason",
                self.completion(thinking_ms),
            ));
        }
        Ok(self.completion(thinking_ms))
    }

    fn finish_partial(&mut self, thinking_ms: Option<u64>) -> Completion {
        self.completion(thinking_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ToolResult, ToolSpec};
    use crate::settings::{ModelSpec, Protocol};

    fn model(thinking: ThinkingStyle) -> ModelSpec {
        ModelSpec {
            name: "claude-sonnet-5-5".into(),
            vision: true,
            thinking,
            context_window: 1_000_000,
            max_output: 64_000,
        }
    }

    fn request_body(thinking: ThinkingStyle, on: bool, messages: &[Message]) -> Value {
        let model = model(thinking);
        let tools = [ToolSpec {
            name: "command".into(),
            description: "run".into(),
            input_schema: json!({"type": "object"}),
        }];
        body(
            &Endpoint {
                protocol: Protocol::Anthropic,
                base_url: "https://api.anthropic.com",
                api_key: "k",
                model: &model,
            },
            &ChatRequest {
                session_id: "s",
                system: "sys",
                messages,
                tools: &tools,
                thinking: on,
            },
        )
    }

    #[test]
    fn body_replays_signed_thinking_and_merges_results_with_interjection() {
        let messages = [
            Message::User(vec![Part::Text("go".into())]),
            Message::Assistant {
                thinking: vec![
                    ThinkingBlock::Thinking {
                        text: "plan".into(),
                        signature: Some("sig".into()),
                    },
                    ThinkingBlock::Thinking {
                        text: "foreign".into(),
                        signature: None,
                    },
                ],
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "t1".into(),
                    name: "command".into(),
                    arguments: json!({"action": "run"}),
                }],
            },
            Message::ToolResults(vec![ToolResult {
                call_id: "t1".into(),
                content: vec![Part::Text("ok".into())],
                is_error: false,
            }]),
            Message::User(vec![Part::Text("also this".into())]),
        ];
        let body = request_body(ThinkingStyle::Adaptive, true, &messages);
        assert_eq!(
            body["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
        assert_eq!(body["max_tokens"], 64_000);
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        let assistant = &body["messages"][1]["content"];
        assert_eq!(assistant.as_array().unwrap().len(), 2);
        assert_eq!(
            assistant[0],
            json!({"type": "thinking", "thinking": "plan", "signature": "sig"})
        );
        assert_eq!(assistant[1]["type"], "tool_use");
        let user = &body["messages"][2];
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(user["content"][0]["type"], "tool_result");
        assert_eq!(user["content"][0]["tool_use_id"], "t1");
        assert_eq!(user["content"][1]["text"], "also this");
        assert_eq!(user["content"][1]["cache_control"]["type"], "ephemeral");
        assert!(user["content"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][0]["input_schema"], json!({"type": "object"}));
    }

    #[test]
    fn thinking_switch_maps_per_style() {
        let messages = [Message::User(vec![Part::Text("x".into())])];
        let off = request_body(ThinkingStyle::Adaptive, false, &messages);
        assert!(off.get("thinking").is_none());
        assert_eq!(off["output_config"], json!({"effort": "low"}));
        let budget = request_body(ThinkingStyle::BudgetTokens, true, &messages);
        assert_eq!(
            budget["thinking"],
            json!({"type": "enabled", "budget_tokens": 32_000})
        );
        let none = request_body(ThinkingStyle::BudgetTokens, false, &messages);
        assert!(none.get("thinking").is_none() && none.get("output_config").is_none());
    }

    #[test]
    fn stream_assembles_blocks_signature_and_usage() {
        let mut stream = Stream::default();
        let mut seen = Vec::new();
        let mut done = false;
        for line in [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":90,"cache_creation_input_tokens":5,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"doing"}}"#,
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"command","input":{}}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"action\""}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":":\"run\"}"}}"#,
            r#"{"type":"ping"}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":42}}"#,
            r#"{"type":"message_stop"}"#,
        ] {
            let mut sink = |event: StreamEvent<'_>| seen.push(format!("{event:?}"));
            if let Flow::Done = stream.accept(line, &mut sink).unwrap() {
                done = true;
            }
        }
        assert!(done);
        assert_eq!(
            seen,
            [
                "Thinking(\"hmm\")",
                "Text(\"doing\")",
                "ToolCall { id: \"t1\", name: \"command\" }"
            ]
        );
        let completion = stream.finish(Some(1)).unwrap();
        assert_eq!(
            completion.thinking,
            [ThinkingBlock::Thinking {
                text: "hmm".into(),
                signature: Some("SIG".into())
            }]
        );
        assert_eq!(completion.text, "doing");
        assert_eq!(completion.tool_calls[0].arguments, json!({"action": "run"}));
        assert_eq!(completion.stop, Some(StopReason::ToolUse));
        assert_eq!(
            completion.usage,
            Some(Usage {
                input_tokens: 105,
                output_tokens: 42,
                cache_read_tokens: 90
            })
        );
    }

    #[test]
    fn overloaded_stream_error_is_retryable() {
        let mut stream = Stream::default();
        let error = stream
            .accept(
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                &mut |_| {},
            )
            .err()
            .unwrap();
        assert!(matches!(error.kind, ErrorKind::Retryable { .. }));
        let error = stream
            .accept(
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad"}}"#,
                &mut |_| {},
            )
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::Fatal);
    }
}
