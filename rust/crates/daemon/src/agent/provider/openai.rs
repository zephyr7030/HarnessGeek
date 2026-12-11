//! OpenAI Chat Completions, as DeepSeek and other compatible services also speak it.

use super::{
    ChatRequest, Completion, Flow, Message, Part, ProtocolStream, ProviderError, StopReason,
    StreamEvent, parse_arguments, parts_text,
};
use crate::agent::settings::{Endpoint, ThinkingStyle};
use crate::agent::records::{ThinkingBlock, Usage};
use serde_json::{Map, Value, json};

pub fn body(endpoint: &Endpoint<'_>, request: &ChatRequest<'_>) -> Value {
    let style = endpoint.model.thinking;
    let mut messages = vec![json!({"role": "system", "content": request.system})];
    for message in request.messages {
        match message {
            Message::User(parts) => {
                messages.push(json!({"role": "user", "content": user_content(parts)}));
            }
            Message::Assistant {
                thinking,
                text,
                tool_calls,
            } => {
                let mut entry = Map::new();
                entry.insert("role".into(), "assistant".into());
                entry.insert(
                    "content".into(),
                    if text.is_empty() {
                        Value::Null
                    } else {
                        text.as_str().into()
                    },
                );
                // DeepSeek requires every earlier turn's reasoning back once tools are in play.
                if style == ThinkingStyle::ThinkingType {
                    let reasoning = reasoning_text(thinking);
                    if !reasoning.is_empty() {
                        entry.insert("reasoning_content".into(), reasoning.into());
                    }
                }
                if !tool_calls.is_empty() {
                    let calls = tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {"name": call.name, "arguments": arguments_text(&call.arguments)},
                            })
                        })
                        .collect::<Vec<_>>();
                    entry.insert("tool_calls".into(), calls.into());
                }
                messages.push(Value::Object(entry));
            }
            Message::ToolResults(results) => {
                let mut images = Vec::new();
                for result in results {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": result.call_id,
                        "content": parts_text(&result.content),
                    }));
                    for part in &result.content {
                        if let Part::Image { .. } = part {
                            images.push(Part::Text(format!(
                                "Image returned by tool call {}:",
                                result.call_id
                            )));
                            images.push(part.clone());
                        }
                    }
                }
                // A tool message cannot carry an image; it follows as a user message.
                if !images.is_empty() {
                    messages.push(json!({"role": "user", "content": user_content(&images)}));
                }
            }
        }
    }
    let mut body = json!({
        "model": endpoint.model.name,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| {
                json!({"type": "function", "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                }})
            })
            .collect();
    }
    match style {
        ThinkingStyle::ThinkingType => {
            let kind = if request.thinking {
                "enabled"
            } else {
                "disabled"
            };
            body["thinking"] = json!({"type": kind});
            body["max_tokens"] = endpoint.model.max_output.into();
        }
        ThinkingStyle::ReasoningEffort => {
            body["reasoning_effort"] = if request.thinking { "high" } else { "low" }.into();
            // Reasoning models refuse `max_tokens`.
            body["max_completion_tokens"] = endpoint.model.max_output.into();
        }
        ThinkingStyle::None
        | ThinkingStyle::Adaptive
        | ThinkingStyle::BudgetTokens
        | ThinkingStyle::ThinkingLevel
        | ThinkingStyle::ThinkingBudget => {
            body["max_tokens"] = endpoint.model.max_output.into();
        }
    }
    body
}

/// Plain text stays a string, which every compatible service accepts.
fn user_content(parts: &[Part]) -> Value {
    if let [Part::Text(text)] = parts {
        return text.as_str().into();
    }
    parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => json!({"type": "text", "text": text}),
            Part::Image {
                media_type,
                data_base64,
            } => json!({"type": "image_url", "image_url": {
                "url": format!("data:{media_type};base64,{data_base64}"),
            }}),
        })
        .collect()
}

fn reasoning_text(thinking: &[ThinkingBlock]) -> String {
    thinking
        .iter()
        .filter_map(|block| match block {
            ThinkingBlock::Thinking { text, .. } => Some(text.as_str()),
            ThinkingBlock::Redacted { .. } | ThinkingBlock::Signature { .. } => None,
        })
        .collect()
}

fn arguments_text(arguments: &Value) -> String {
    match arguments {
        Value::String(raw) => raw.clone(),
        other => other.to_string(),
    }
}

struct PendingCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
pub struct Stream {
    reasoning: String,
    text: String,
    calls: Vec<PendingCall>,
    finish: Option<String>,
    usage: Option<Usage>,
}

const DSML_TOKEN: &str = "\u{FF5C}DSML\u{FF5C}";

/// Strips leaked DeepSeek internal DSML markers (`<｜DSML｜...>`) from text or command arguments.
fn strip_dsml(text: &str) -> String {
    if !text.contains(DSML_TOKEN) {
        return text.to_owned();
    }
    let mut cut = text.len();
    for marker in [
        "<\u{FF5C}DSML\u{FF5C}function_calls",
        "</\u{FF5C}DSML\u{FF5C}function_calls",
        "<\u{FF5C}DSML\u{FF5C}invoke",
        "</\u{FF5C}DSML\u{FF5C}invoke",
        "\u{FF5C}DSML\u{FF5C}function_calls",
        "\u{FF5C}DSML\u{FF5C}invoke",
    ] {
        if let Some(pos) = text.find(marker) {
            cut = cut.min(pos);
        }
    }
    let head = &text[..cut];
    let mut cleaned = String::with_capacity(head.len());
    let mut rest = head;
    while let Some(tok) = rest.find(DSML_TOKEN) {
        let prefix = &rest[..tok];
        let tag_start = if prefix.ends_with("</") {
            tok - 2
        } else if prefix.ends_with('<') {
            tok - 1
        } else {
            tok
        };
        cleaned.push_str(&rest[..tag_start]);
        let after_tok = &rest[tok + DSML_TOKEN.len()..];
        if let Some(gt) = after_tok.find('>') {
            rest = &after_tok[gt + 1..];
        } else if let Some(nl) = after_tok.find('\n') {
            rest = &after_tok[nl..];
        } else {
            rest = "";
        }
    }
    cleaned.push_str(rest);
    cleaned.trim_end().to_owned()
}

fn clean_dsml_in_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            if text.contains(DSML_TOKEN) {
                *text = strip_dsml(text);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(clean_dsml_in_value),
        Value::Object(map) => map.values_mut().for_each(clean_dsml_in_value),
        _ => {}
    }
}

fn clean_dsml_arguments(raw: &str) -> Value {
    let mut parsed = parse_arguments(raw);
    if parsed.is_object() {
        clean_dsml_in_value(&mut parsed);
        return parsed;
    }
    if raw.contains(DSML_TOKEN) {
        let stripped = strip_dsml(raw);
        let mut retried = parse_arguments(&stripped);
        clean_dsml_in_value(&mut retried);
        return retried;
    }
    parsed
}

impl Stream {
    fn completion(&mut self, thinking_ms: Option<u64>) -> Completion {
        let thinking = if self.reasoning.is_empty() {
            Vec::new()
        } else {
            vec![ThinkingBlock::Thinking {
                text: std::mem::take(&mut self.reasoning),
                signature: None,
            }]
        };
        Completion {
            thinking,
            text: strip_dsml(&std::mem::take(&mut self.text)),
            tool_calls: self
                .calls
                .drain(..)
                .map(|call| super::ToolCall {
                    id: call.id,
                    name: call.name,
                    arguments: clean_dsml_arguments(&call.arguments),
                })
                .collect(),
            usage: self.usage,
            stop: self.finish.as_deref().map(|reason| match reason {
                "stop" => StopReason::EndTurn,
                "tool_calls" => StopReason::ToolUse,
                "length" => StopReason::MaxTokens,
                "content_filter" => StopReason::Refusal,
                other => StopReason::Other(other.to_owned()),
            }),
            thinking_ms,
        }
    }
}

impl ProtocolStream for Stream {
    fn accept(
        &mut self,
        data: &str,
        sink: &mut dyn FnMut(StreamEvent<'_>),
    ) -> Result<Flow, ProviderError> {
        if data.trim() == "[DONE]" {
            return Ok(Flow::Done);
        }
        let chunk: Value = serde_json::from_str(data)
            .map_err(|_| ProviderError::fatal("the model stream sent invalid JSON"))?;
        if let Some(message) = chunk.pointer("/error/message").and_then(Value::as_str) {
            let code = chunk
                .pointer("/error/code")
                .or_else(|| chunk.pointer("/error/type"))
                .map(|code| {
                    code.as_str()
                        .map_or_else(|| code.to_string(), str::to_owned)
                })
                .unwrap_or_default();
            return Err(ProviderError::new(
                super::error::classify(None, &code, message),
                format!("model stream error: {message}"),
                Completion::default(),
            ));
        }
        if let Some(usage) = chunk.get("usage").filter(|usage| usage.is_object()) {
            let count = |pointer: &str| usage.pointer(pointer).and_then(Value::as_u64);
            self.usage = Some(Usage {
                input_tokens: count("/prompt_tokens").unwrap_or(0),
                output_tokens: count("/completion_tokens").unwrap_or(0),
                cache_read_tokens: count("/prompt_cache_hit_tokens")
                    .or_else(|| count("/prompt_tokens_details/cached_tokens"))
                    .unwrap_or(0),
            });
        }
        let Some(choice) = chunk.pointer("/choices/0") else {
            return Ok(Flow::Continue);
        };
        let delta = &choice["delta"];
        if let Some(reasoning) = delta["reasoning_content"]
            .as_str()
            .filter(|text| !text.is_empty())
        {
            sink(StreamEvent::Thinking(reasoning));
            self.reasoning.push_str(reasoning);
        }
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            sink(StreamEvent::Text(text));
            self.text.push_str(text);
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = call["index"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .unwrap_or(self.calls.len());
            if index > self.calls.len() {
                return Err(ProviderError::fatal("the model stream skipped a tool call"));
            }
            if index == self.calls.len() {
                self.calls.push(PendingCall {
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
            }
            let pending = &mut self.calls[index];
            if let Some(id) = call["id"].as_str() {
                pending.id = id.to_owned();
            }
            if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                pending.name.push_str(name);
                sink(StreamEvent::ToolCall {
                    id: &pending.id,
                    name: &pending.name,
                });
            }
            if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str) {
                pending.arguments.push_str(arguments);
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_owned());
        }
        Ok(Flow::Continue)
    }

    fn finish(&mut self, thinking_ms: Option<u64>) -> Result<Completion, ProviderError> {
        if self.finish.is_none() {
            return Err(ProviderError::retryable(
                "the model stream ended without a finish reason",
                self.completion(thinking_ms),
            ));
        }
        if let Some(call) = self
            .calls
            .iter()
            .find(|call| call.id.is_empty() || call.name.is_empty())
        {
            let message = format!("the model sent an incomplete tool call {:?}", call.name);
            return Err(ProviderError::retryable(
                message,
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
    use crate::agent::provider::{ToolCall, ToolResult, ToolSpec};
    use crate::agent::settings::{ModelSpec, Protocol};

    fn model(thinking: ThinkingStyle) -> ModelSpec {
        ModelSpec {
            name: "deepseek-flash".into(),
            vision: true,
            thinking,
            thinking_enabled: crate::agent::settings::DEFAULT_THINKING_ENABLED,
            context_window: 1_000_000,
            max_output: 32_000,
        }
    }

    fn endpoint(model: &ModelSpec) -> Endpoint<'_> {
        Endpoint {
            protocol: Protocol::Openai,
            base_url: "https://api.deepseek.com",
            api_key: "k",
            model,
        }
    }

    fn feed(stream: &mut Stream, lines: &[&str]) -> (Vec<String>, bool) {
        let mut seen = Vec::new();
        let mut done = false;
        for line in lines {
            let mut sink = |event: StreamEvent<'_>| seen.push(format!("{event:?}"));
            if let Flow::Done = stream.accept(line, &mut sink).unwrap() {
                done = true;
            }
        }
        (seen, done)
    }

    #[test]
    fn deepseek_body_returns_reasoning_and_splits_tool_images() {
        let model = model(ThinkingStyle::ThinkingType);
        let messages = [
            Message::User(vec![Part::Text("look".into())]),
            Message::Assistant {
                thinking: vec![ThinkingBlock::Thinking {
                    text: "need a screenshot".into(),
                    signature: None,
                }],
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "visual".into(),
                    arguments: json!({"action": "observe"}),
                }],
            },
            Message::ToolResults(vec![ToolResult {
                call_id: "c1".into(),
                content: vec![
                    Part::Text("3 nodes".into()),
                    Part::Image {
                        media_type: "image/png".into(),
                        data_base64: "AAAA".into(),
                    },
                ],
                is_error: false,
            }]),
        ];
        let tools = [ToolSpec {
            name: "visual".into(),
            description: "screen".into(),
            input_schema: json!({"type": "object"}),
        }];
        let body = body(
            &endpoint(&model),
            &ChatRequest {
                session_id: "s",
                system: "sys",
                messages: &messages,
                tools: &tools,
                thinking: true,
            },
        );
        assert_eq!(body["thinking"], json!({"type": "enabled"}));
        assert_eq!(body["max_tokens"], 32_000);
        assert_eq!(
            body["messages"][0],
            json!({"role": "system", "content": "sys"})
        );
        assert_eq!(
            body["messages"][1],
            json!({"role": "user", "content": "look"})
        );
        assert_eq!(
            body["messages"][2]["reasoning_content"],
            "need a screenshot"
        );
        assert_eq!(body["messages"][2]["content"], Value::Null);
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"],
            "{\"action\":\"observe\"}"
        );
        assert_eq!(
            body["messages"][3],
            json!({"role": "tool", "tool_call_id": "c1", "content": "3 nodes"})
        );
        assert_eq!(body["messages"][4]["role"], "user");
        assert_eq!(
            body["messages"][4]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
        assert_eq!(body["tools"][0]["function"]["name"], "visual");
    }

    #[test]
    fn reasoning_effort_uses_completion_token_limit_and_no_reasoning_echo() {
        let model = model(ThinkingStyle::ReasoningEffort);
        let messages = [Message::Assistant {
            thinking: vec![ThinkingBlock::Thinking {
                text: "x".into(),
                signature: None,
            }],
            text: "hi".into(),
            tool_calls: vec![],
        }];
        let body = body(
            &endpoint(&model),
            &ChatRequest {
                session_id: "s",
                system: "s",
                messages: &messages,
                tools: &[],
                thinking: false,
            },
        );
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["max_completion_tokens"], 32_000);
        assert!(body.get("max_tokens").is_none() && body.get("tools").is_none());
        assert!(body["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn stream_assembles_reasoning_text_tool_calls_and_usage() {
        let mut stream = Stream::default();
        let (seen, done) = feed(
            &mut stream,
            &[
                r#"{"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"think "}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"reasoning_content":"more"}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"content":"ok"}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"command","arguments":""}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"action\":"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"run\"}"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_cache_hit_tokens":64}}"#,
                "[DONE]",
            ],
        );
        assert!(done);
        assert_eq!(
            seen,
            [
                "Thinking(\"think \")",
                "Thinking(\"more\")",
                "Text(\"ok\")",
                "ToolCall { id: \"c1\", name: \"command\" }"
            ]
        );
        let completion = stream.finish(Some(5)).unwrap();
        assert_eq!(
            completion.thinking,
            [ThinkingBlock::Thinking {
                text: "think more".into(),
                signature: None
            }]
        );
        assert_eq!(completion.text, "ok");
        assert_eq!(completion.tool_calls[0].arguments, json!({"action": "run"}));
        assert_eq!(completion.stop, Some(StopReason::ToolUse));
        assert_eq!(
            completion.usage,
            Some(Usage {
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 64
            })
        );
    }

    #[test]
    fn a_stream_without_finish_reason_is_retryable_with_its_partial_text() {
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[r#"{"choices":[{"index":0,"delta":{"content":"par"}}]}"#],
        );
        let error = stream.finish(None).unwrap_err();
        assert!(error.retryable);
        assert_eq!(error.partial.text, "par");
    }

    #[test]
    fn invalid_argument_json_is_kept_raw() {
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"x","arguments":"{oops"}}]},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_eq!(
            stream.finish(None).unwrap().tool_calls[0].arguments,
            json!("{oops")
        );
    }

    #[test]
    fn leaked_dsml_markers_are_stripped_from_commands_and_text() {
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[
                r#"{"choices":[{"index":0,"delta":{"content":"Done\n<｜DSML｜function_calls><｜DSML｜invoke name=\"x\"></｜DSML｜invoke>"}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"command","arguments":"{\"action\":\"run\",\"input\":{\"command\":\"uname -a | grep Linux\\n<｜DSML｜function_calls><｜DSML｜invoke name=\\\"read\\\">\"}}"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"command","arguments":"{\"action\":\"run\",\"input\":{\"command\":\"id</｜DSML｜parameter>\"}}"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":2,"id":"c3","function":{"name":"command","arguments":"{\"action\":\"run\",\"input\":{\"command\":\"echo hi\"}}<｜DSML｜invoke name=\"extra\">"}}]},"finish_reason":"tool_calls"}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":3,"id":"c4","function":{"name":"command","arguments":"{\"action\":\"run\",\"input\":{\"command\":\"cat <in.txt ｜DSML｜parameter name=\\\"x\\\">\"}}"}}]}}]}"#,
            ],
        );
        let completion = stream.finish(None).unwrap();
        assert_eq!(completion.text, "Done");
        assert_eq!(
            completion.tool_calls[0].arguments,
            json!({"action": "run", "input": {"command": "uname -a | grep Linux"}})
        );
        assert_eq!(
            completion.tool_calls[1].arguments,
            json!({"action": "run", "input": {"command": "id"}})
        );
        assert_eq!(
            completion.tool_calls[2].arguments,
            json!({"action": "run", "input": {"command": "echo hi"}})
        );
        assert_eq!(
            completion.tool_calls[3].arguments,
            json!({"action": "run", "input": {"command": "cat <in.txt"}})
        );
    }
}
