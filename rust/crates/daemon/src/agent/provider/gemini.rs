//! Google Gemini `streamGenerateContent` (ai.google.dev/api/generate-content, 2026-12-02).
//!
//! Gemini returns opaque thought signatures on any part of a reply, and a later request must
//! carry each one back on the same part. A signed thought keeps its signature in its thinking
//! block; a signature on a text or function-call part is kept as a [ThinkingBlock::Signature]
//! naming that part.

use super::{
    ChatRequest, Completion, Flow, Message, Part, ProtocolStream, ProviderError, StopReason,
    StreamEvent, ToolCall, error::Failure,
};
use crate::agent::settings::{Endpoint, ThinkingStyle};
use crate::agent::records::{ThinkingBlock, Usage};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// Prefix of a call id made here for a function call Gemini sent without one; it is never
/// sent back, since Gemini did not issue it.
const LOCAL_CALL_PREFIX: &str = "local-";

pub fn body(endpoint: &Endpoint<'_>, request: &ChatRequest<'_>) -> Value {
    let names: HashMap<&str, &str> = request
        .messages
        .iter()
        .filter_map(|message| match message {
            Message::Assistant { tool_calls, .. } => Some(tool_calls),
            _ => None,
        })
        .flatten()
        .map(|call| (call.id.as_str(), call.name.as_str()))
        .collect();
    let mut contents: Vec<Value> = Vec::new();
    for message in request.messages {
        let (role, parts) = match message {
            Message::User(parts) => ("user", parts.iter().map(part).collect::<Vec<_>>()),
            Message::Assistant {
                thinking,
                text,
                tool_calls,
            } => ("model", model_parts(thinking, text, tool_calls)),
            Message::ToolResults(results) => {
                let mut parts = Vec::new();
                let mut images = Vec::new();
                for result in results {
                    let text = result
                        .content
                        .iter()
                        .filter_map(|part| match part {
                            Part::Text(text) => Some(text.as_str()),
                            Part::Image { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let key = if result.is_error { "error" } else { "output" };
                    let mut response = json!({
                        "name": names.get(result.call_id.as_str()).copied().unwrap_or_default(),
                        "response": {key: text},
                    });
                    if !result.call_id.starts_with(LOCAL_CALL_PREFIX) {
                        response["id"] = json!(result.call_id);
                    }
                    parts.push(json!({"functionResponse": response}));
                    images.extend(
                        result
                            .content
                            .iter()
                            .filter(|part| matches!(part, Part::Image { .. }))
                            .map(part),
                    );
                }
                parts.extend(images);
                ("user", parts)
            }
        };
        if parts.is_empty() {
            continue;
        }
        // Tool results and an interjection after them form one user turn.
        match contents.last_mut() {
            Some(last) if last["role"] == role => {
                last["parts"]
                    .as_array_mut()
                    .expect("parts is an array")
                    .extend(parts);
            }
            _ => contents.push(json!({"role": role, "parts": parts})),
        }
    }
    let model = endpoint.model;
    let mut generation = json!({"maxOutputTokens": model.max_output});
    match (model.thinking, request.thinking) {
        (ThinkingStyle::ThinkingLevel, true) => {
            generation["thinkingConfig"] =
                json!({"thinkingLevel": "HIGH", "includeThoughts": true});
        }
        // Gemini 3 models cannot turn thinking off; LOW is the least every one of them takes.
        (ThinkingStyle::ThinkingLevel, false) => {
            generation["thinkingConfig"] = json!({"thinkingLevel": "LOW"});
        }
        (ThinkingStyle::ThinkingBudget, true) => {
            generation["thinkingConfig"] = json!({"thinkingBudget": -1, "includeThoughts": true});
        }
        (ThinkingStyle::ThinkingBudget, false) => {
            generation["thinkingConfig"] = json!({"thinkingBudget": 0});
        }
        _ => {}
    }
    let mut body = json!({
        "systemInstruction": {"parts": [{"text": request.system}]},
        "contents": contents,
        "generationConfig": generation,
    });
    if !request.tools.is_empty() {
        let declarations: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parametersJsonSchema": tool.input_schema,
                })
            })
            .collect();
        body["tools"] = json!([{"functionDeclarations": declarations}]);
    }
    body
}

/// A reply as Gemini sent it: signed thoughts, the text, then the calls, each signature back on
/// its own part. Unsigned thoughts are summaries Gemini does not need again.
fn model_parts(thinking: &[ThinkingBlock], text: &str, tool_calls: &[ToolCall]) -> Vec<Value> {
    let mut parts = Vec::new();
    let mut text_parts = Vec::new();
    let mut call_signatures = HashMap::new();
    for block in thinking {
        match block {
            ThinkingBlock::Thinking {
                text,
                signature: Some(signature),
            } => parts.push(json!({"text": text, "thought": true, "thoughtSignature": signature})),
            ThinkingBlock::Signature {
                signature,
                call_id: Some(call_id),
                ..
            } => {
                call_signatures.insert(call_id.as_str(), signature);
            }
            ThinkingBlock::Signature {
                signature,
                call_id: None,
                text_end,
            } => text_parts.push((signature, *text_end)),
            ThinkingBlock::Thinking { .. } | ThinkingBlock::Redacted { .. } => {}
        }
    }
    // Each signed text part goes back as it came, its signature on it; unsigned text after
    // the last one is a part of its own.
    let mut start = 0;
    for (signature, end) in text_parts {
        let mut end = end
            .and_then(|end| usize::try_from(end).ok())
            .unwrap_or(text.len())
            .clamp(start, text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        parts.push(json!({"text": &text[start..end], "thoughtSignature": signature}));
        start = end;
    }
    if start < text.len() {
        parts.push(json!({"text": &text[start..]}));
    }
    for call in tool_calls {
        let args = match &call.arguments {
            Value::Object(_) => call.arguments.clone(),
            _ => json!({}),
        };
        let mut function = json!({"name": call.name, "args": args});
        if !call.id.starts_with(LOCAL_CALL_PREFIX) {
            function["id"] = json!(call.id);
        }
        let mut part = json!({"functionCall": function});
        if let Some(signature) = call_signatures.get(call.id.as_str()) {
            part["thoughtSignature"] = json!(signature);
        }
        parts.push(part);
    }
    parts
}

fn part(part: &Part) -> Value {
    match part {
        Part::Text(text) => json!({"text": text}),
        Part::Image {
            media_type,
            data_base64,
        } => json!({"inlineData": {"mimeType": media_type, "data": data_base64}}),
    }
}

#[derive(Default)]
pub struct Stream {
    thinking: Vec<ThinkingBlock>,
    text: String,
    calls: Vec<ToolCall>,
    usage: Option<Usage>,
    finish: Option<String>,
}

impl Stream {
    fn completion(&mut self, thinking_ms: Option<u64>) -> Completion {
        let called = !self.calls.is_empty();
        Completion {
            thinking: std::mem::take(&mut self.thinking),
            text: std::mem::take(&mut self.text),
            tool_calls: std::mem::take(&mut self.calls),
            usage: self.usage,
            stop: self.finish.as_deref().map(|reason| match reason {
                "STOP" if called => StopReason::ToolUse,
                "STOP" => StopReason::EndTurn,
                "MAX_TOKENS" => StopReason::MaxTokens,
                "SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "RECITATION" => {
                    StopReason::Refusal
                }
                other => StopReason::Other(other.to_owned()),
            }),
            thinking_ms,
        }
    }

    fn thought(&mut self, text: &str, signature: Option<&str>) {
        match self.thinking.last_mut() {
            Some(ThinkingBlock::Thinking {
                text: buffer,
                signature: None,
            }) => buffer.push_str(text),
            _ => self.thinking.push(ThinkingBlock::Thinking {
                text: text.to_owned(),
                signature: None,
            }),
        }
        // A signature closes the thought it arrived on.
        if let (
            Some(signature),
            Some(ThinkingBlock::Thinking {
                signature: slot, ..
            }),
        ) = (signature, self.thinking.last_mut())
        {
            *slot = Some(signature.to_owned());
        }
    }
}

impl ProtocolStream for Stream {
    fn accept(
        &mut self,
        data: &str,
        sink: &mut dyn FnMut(StreamEvent<'_>),
    ) -> Result<Flow, ProviderError> {
        let chunk: Value = serde_json::from_str(data)
            .map_err(|_| ProviderError::fatal("the model stream sent invalid JSON"))?;
        if let Some(error) = chunk.get("error") {
            let message = error["message"].as_str().unwrap_or_default();
            let code = error["status"].as_str().unwrap_or_default();
            return Err(ProviderError::new(
                super::error::classify(
                    error["code"]
                        .as_u64()
                        .and_then(|code| u16::try_from(code).ok()),
                    code,
                    message,
                ),
                format!("model stream error: {message}"),
                Completion::default(),
            ));
        }
        if let Some(reason) = chunk
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
        {
            return Err(ProviderError::new(
                Failure::ContentFilter,
                format!("the prompt was blocked: {reason}"),
                Completion::default(),
            ));
        }
        if let Some(usage) = chunk.get("usageMetadata").filter(|usage| usage.is_object()) {
            let count = |key: &str| usage[key].as_u64().unwrap_or(0);
            self.usage = Some(Usage {
                input_tokens: count("promptTokenCount"),
                output_tokens: count("candidatesTokenCount") + count("thoughtsTokenCount"),
                cache_read_tokens: count("cachedContentTokenCount"),
            });
        }
        let candidate = &chunk["candidates"][0];
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let signature = part["thoughtSignature"].as_str();
            if part["thought"] == true {
                let text = part["text"].as_str().unwrap_or_default();
                if !text.is_empty() {
                    sink(StreamEvent::Thinking(text));
                }
                self.thought(text, signature);
            } else if let Some(call) = part.get("functionCall") {
                let name = call["name"].as_str().unwrap_or_default().to_owned();
                if name.is_empty() {
                    return Err(ProviderError::fatal(
                        "the model sent a function call without a name",
                    ));
                }
                let id = call["id"].as_str().map_or_else(
                    || format!("{LOCAL_CALL_PREFIX}{}", uuid::Uuid::new_v4().simple()),
                    str::to_owned,
                );
                sink(StreamEvent::ToolCall {
                    id: &id,
                    name: &name,
                });
                if let Some(signature) = signature {
                    self.thinking.push(ThinkingBlock::Signature {
                        signature: signature.to_owned(),
                        call_id: Some(id.clone()),
                        text_end: None,
                    });
                }
                let arguments = match &call["args"] {
                    Value::Object(args) => Value::Object(args.clone()),
                    _ => Value::Object(Map::new()),
                };
                self.calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            } else if let Some(text) = part["text"].as_str() {
                if !text.is_empty() {
                    sink(StreamEvent::Text(text));
                    self.text.push_str(text);
                }
                // A signature closes the text part it arrived on; the stream's chunks before
                // it are that part's text.
                if let Some(signature) = signature {
                    self.thinking.push(ThinkingBlock::Signature {
                        signature: signature.to_owned(),
                        call_id: None,
                        text_end: Some(self.text.len() as u64),
                    });
                }
            }
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            match reason {
                // The model wrote a call it could not finish: asking again usually works.
                "MALFORMED_FUNCTION_CALL" => {
                    return Err(ProviderError::new(
                        Failure::Stream,
                        "the model wrote a malformed function call",
                        self.completion(None),
                    ));
                }
                "MISSING_THOUGHT_SIGNATURE" => {
                    return Err(ProviderError::new(
                        Failure::InvalidRequest,
                        "Gemini refused a request missing a thought signature",
                        Completion::default(),
                    ));
                }
                _ => {}
            }
            self.finish = Some(reason.to_owned());
            return Ok(Flow::Done);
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
        Ok(self.completion(thinking_ms))
    }

    fn finish_partial(&mut self, thinking_ms: Option<u64>) -> Completion {
        self.completion(thinking_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::provider::ToolResult;
    use crate::agent::settings::{ModelSpec, Protocol};

    fn spec(thinking: ThinkingStyle) -> ModelSpec {
        ModelSpec {
            name: "gemini-3-pro".into(),
            vision: true,
            thinking,
            thinking_enabled: crate::agent::settings::DEFAULT_THINKING_ENABLED,
            context_window: 1_000_000,
            max_output: 64_000,
        }
    }

    fn feed(stream: &mut Stream, chunks: &[&str]) -> Vec<String> {
        let mut seen = Vec::new();
        for chunk in chunks {
            let _ = stream.accept(chunk, &mut |event| seen.push(format!("{event:?}")));
        }
        seen
    }

    #[test]
    fn signed_text_parts_go_back_one_by_one() {
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"first "},{"text":"part","thoughtSignature":"T1"}]}}]}"#,
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"second","thoughtSignature":"T2"},{"text":" tail"}]},"finishReason":"STOP"}]}"#,
            ],
        );
        let completion = stream.finish(None).unwrap();
        assert_eq!(completion.text, "first partsecond tail");
        let parts = model_parts(&completion.thinking, &completion.text, &[]);
        assert_eq!(
            parts,
            [
                json!({"text": "first part", "thoughtSignature": "T1"}),
                json!({"text": "second", "thoughtSignature": "T2"}),
                json!({"text": " tail"}),
            ]
        );
        // A signature stored before parts were told apart still covers the whole text.
        let old = [ThinkingBlock::Signature {
            signature: "T".into(),
            call_id: None,
            text_end: None,
        }];
        assert_eq!(
            model_parts(&old, "all", &[]),
            [json!({"text": "all", "thoughtSignature": "T"})]
        );
    }

    #[test]
    fn a_reply_keeps_each_signature_on_its_part_and_sends_it_back() {
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"plan","thought":true}]}}]}"#,
                r#"{"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"command","args":{"command":"ls"}},"thoughtSignature":"S1"},{"functionCall":{"id":"c2","name":"command","args":{"command":"df"}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":3,"thoughtsTokenCount":4}}"#,
            ],
        );
        let completion = stream.finish(None).unwrap();
        assert_eq!(completion.stop, Some(StopReason::ToolUse));
        assert_eq!(completion.usage.unwrap().output_tokens, 7);
        assert_eq!(completion.tool_calls.len(), 2);
        let local = &completion.tool_calls[0].id;
        assert!(local.starts_with(LOCAL_CALL_PREFIX));
        assert_eq!(completion.tool_calls[1].id, "c2");

        let messages = vec![
            Message::User(vec![Part::Text("hi".into())]),
            Message::Assistant {
                thinking: completion.thinking.clone(),
                text: completion.text.clone(),
                tool_calls: completion.tool_calls.clone(),
            },
            Message::ToolResults(vec![
                ToolResult {
                    call_id: local.clone(),
                    content: vec![Part::Text("a".into())],
                    is_error: false,
                },
                ToolResult {
                    call_id: "c2".into(),
                    content: vec![Part::Text("no".into())],
                    is_error: true,
                },
            ]),
        ];
        let model = spec(ThinkingStyle::ThinkingLevel);
        let endpoint = Endpoint {
            protocol: Protocol::Gemini,
            base_url: "",
            api_key: "",
            model: &model,
        };
        let request = ChatRequest {
            session_id: "s",
            system: "sys",
            messages: &messages,
            tools: &[],
            thinking: true,
        };
        let body = body(&endpoint, &request);
        let reply = &body["contents"][1];
        assert_eq!(reply["role"], "model");
        // The unsigned thought summary is not sent back.
        assert_eq!(
            reply["parts"][0],
            json!({"functionCall": {"name": "command", "args": {"command": "ls"}}, "thoughtSignature": "S1"})
        );
        assert_eq!(
            reply["parts"][1],
            json!({"functionCall": {"id": "c2", "name": "command", "args": {"command": "df"}}})
        );
        let results = &body["contents"][2]["parts"];
        assert_eq!(
            results[0],
            json!({"functionResponse": {"name": "command", "response": {"output": "a"}}})
        );
        assert_eq!(
            results[1],
            json!({"functionResponse": {"id": "c2", "name": "command", "response": {"error": "no"}}})
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "sys");
    }

    #[test]
    fn a_blocked_prompt_and_a_cut_reply_are_told_apart() {
        let mut stream = Stream::default();
        let error = stream
            .accept(
                r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#,
                &mut |_| {},
            )
            .err()
            .unwrap();
        assert_eq!(error.failure, Failure::ContentFilter);
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[
                r#"{"candidates":[{"content":{"parts":[{"text":"half"}]},"finishReason":"MAX_TOKENS"}]}"#,
            ],
        );
        let completion = stream.finish(None).unwrap();
        assert_eq!(completion.stop, Some(StopReason::MaxTokens));
        assert_eq!(completion.text, "half");
        let mut stream = Stream::default();
        feed(
            &mut stream,
            &[r#"{"candidates":[{"content":{"parts":[{"text":"par"}]}}]}"#],
        );
        let error = stream.finish(None).unwrap_err();
        assert!(error.retryable);
        assert_eq!(error.partial.text, "par");
    }

    #[test]
    fn thinking_budget_turns_thinking_off_with_zero() {
        let model = spec(ThinkingStyle::ThinkingBudget);
        let endpoint = Endpoint {
            protocol: Protocol::Gemini,
            base_url: "",
            api_key: "",
            model: &model,
        };
        let request = ChatRequest {
            session_id: "s",
            system: "",
            messages: &[],
            tools: &[],
            thinking: false,
        };
        assert_eq!(
            body(&endpoint, &request)["generationConfig"]["thinkingConfig"],
            json!({"thinkingBudget": 0})
        );
    }
}
