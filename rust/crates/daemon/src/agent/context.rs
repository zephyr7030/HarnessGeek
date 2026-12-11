//! Context assembly (agent.md §2.1, §6; architecture.md §4.2): the transcript as the messages
//! a model receives.

use crate::agent::provider::{Message, Part, ToolCall, ToolResult};
use crate::agent::store::effective;
use crate::agent::records::{RecordBody, ToolOutcome, TranscriptRecord, UserSource};
use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
use serde_json::Value;

const SUMMARY_PREFIX: &str = "Summary of the earlier conversation:\n";

/// The messages for the next model request. `resolve` turns a blob name (an attachment or a
/// screenshot) into what this model gets: the image, or text standing in for it.
///
/// - Records voided by a rewind, and those a summary replaces, are left out; the latest
///   summary opens the conversation.
/// - An incomplete assistant record (a failed stream) is never sent.
/// - An `ask_user` answer is that call's tool result.
/// - Every tool call must have its result; a missing one is an error, never filled in here.
/// - Tool results up to `cleared_through` are replaced by a placeholder naming the record, and
///   only the newest screenshot is sent (agent.md §6).
pub fn messages(
    records: &[TranscriptRecord],
    resolve: &dyn Fn(&str) -> Part,
    cleared_through: u64,
) -> Result<Vec<Message>, ToolError> {
    let records = effective(records);
    let newest_image = records
        .iter()
        .rev()
        .find(|record| matches!(&record.body, RecordBody::ToolResult { images, .. } if !images.is_empty()))
        .map_or(0, |record| record.seq);
    let mut calls: std::collections::HashMap<&str, (&str, &Value)> =
        std::collections::HashMap::new();
    let summary = records.iter().rev().find_map(|record| match &record.body {
        RecordBody::Summary { text, last_seq, .. } => Some((text, *last_seq)),
        _ => None,
    });
    let mut builder = Builder::default();
    if let Some((text, _)) = summary {
        builder.output.push(Message::User(vec![Part::Text(format!(
            "{SUMMARY_PREFIX}{text}"
        ))]));
    }
    let replaced_through = summary.map_or(0, |(_, last_seq)| last_seq);
    for record in records
        .into_iter()
        .filter(|record| record.seq > replaced_through)
    {
        match &record.body {
            RecordBody::User {
                source: UserSource::Answer,
                answers_call,
                text,
                attachments,
                ..
            } => {
                let call_id = answers_call.clone().ok_or_else(|| {
                    ToolError::new(ErrorCode::InternalError, "an answer names no call")
                })?;
                let mut content: Vec<Part> = attachments.iter().map(|name| resolve(name)).collect();
                content.push(Part::Text(text.clone()));
                builder.results.push(ToolResult {
                    call_id,
                    content,
                    is_error: false,
                });
            }
            RecordBody::User {
                text, attachments, ..
            } => {
                builder.flush()?;
                let mut parts: Vec<Part> = attachments.iter().map(|name| resolve(name)).collect();
                parts.push(Part::Text(text.clone()));
                builder.output.push(Message::User(parts));
            }
            RecordBody::Assistant {
                complete: false, ..
            } => {}
            RecordBody::Assistant { thinking, text, .. } => {
                builder.flush()?;
                builder.assistant = Some(Assistant {
                    thinking: thinking.clone(),
                    text: text.clone(),
                    calls: Vec::new(),
                });
            }
            RecordBody::ToolCall {
                call_id,
                tool,
                arguments,
            } => {
                calls.insert(call_id, (tool, arguments));
                let assistant = builder.assistant.as_mut().ok_or_else(|| {
                    ToolError::new(
                        ErrorCode::InternalError,
                        "a tool call has no assistant record",
                    )
                })?;
                assistant.calls.push(ToolCall {
                    id: call_id.clone(),
                    name: tool.clone(),
                    arguments: arguments.clone(),
                });
            }
            RecordBody::ToolResult {
                call_id,
                outcome,
                output,
                images,
            } => {
                let content = if record.seq <= cleared_through {
                    let (tool, arguments) = calls
                        .get(call_id.as_str())
                        .copied()
                        .unwrap_or(("a tool", &Value::Null));
                    vec![Part::Text(folded(
                        tool, arguments, *outcome, output, record.seq,
                    ))]
                } else {
                    let mut content = vec![Part::Text(output_text(output))];
                    if record.seq == newest_image {
                        content.extend(images.iter().map(|name| resolve(name)));
                    } else if !images.is_empty() {
                        content.push(Part::Text(
                            "[an earlier screenshot, no longer shown]".into(),
                        ));
                    }
                    content
                };
                builder.results.push(ToolResult {
                    call_id: call_id.clone(),
                    content,
                    is_error: *outcome != ToolOutcome::Ok,
                });
            }
            RecordBody::Diff { .. }
            | RecordBody::Summary { .. }
            | RecordBody::Rewind { .. }
            | RecordBody::TurnEnd { .. } => {}
        }
    }
    builder.flush()?;
    Ok(builder.output)
}

/// A tool's output as the model reads it.
/// A cleared tool result folded to one line: the call, its outcome and how its output began,
/// with the record that holds the whole output (agent.md §6).
fn folded(tool: &str, arguments: &Value, outcome: ToolOutcome, output: &Value, seq: u64) -> String {
    const HEAD_CHARS: usize = 120;
    let input = arguments.get("input").unwrap_or(arguments);
    let action = arguments["action"].as_str().unwrap_or_default();
    let subject = [
        "command",
        "path",
        "url",
        "query",
        "package_name",
        "name",
        "id",
    ]
    .iter()
    .find_map(|key| input[key].as_str())
    .or_else(|| input.pointer("/target/value").and_then(Value::as_str))
    .unwrap_or_default();
    let call = [tool, action, subject]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let call: String = call.chars().take(HEAD_CHARS).collect();
    let text = output_text(output);
    let text = output
        .get("stdout")
        .and_then(Value::as_str)
        .filter(|stdout| !stdout.trim().is_empty())
        .map_or(text, str::to_owned);
    let mut head: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if head.chars().count() > HEAD_CHARS {
        head = head.chars().take(HEAD_CHARS).collect::<String>() + "…";
    }
    let outcome = match outcome {
        ToolOutcome::Ok => "ok",
        ToolOutcome::Error => "error",
        ToolOutcome::Cancelled => "cancelled",
    };
    format!(
        "[folded: {call} -> {outcome}; began: {head}; whole output: session read with seq {seq}]"
    )
}

pub fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

struct Assistant {
    thinking: Vec<crate::agent::records::ThinkingBlock>,
    text: String,
    calls: Vec<ToolCall>,
}

#[derive(Default)]
struct Builder {
    output: Vec<Message>,
    assistant: Option<Assistant>,
    results: Vec<ToolResult>,
}

impl Builder {
    /// Closes the open assistant message and its results, in call order.
    fn flush(&mut self) -> Result<(), ToolError> {
        let Some(assistant) = self.assistant.take() else {
            if self.results.is_empty() {
                return Ok(());
            }
            return Err(ToolError::new(
                ErrorCode::InternalError,
                "a tool result has no tool call",
            ));
        };
        let mut results = std::mem::take(&mut self.results);
        let mut ordered = Vec::with_capacity(assistant.calls.len());
        for call in &assistant.calls {
            let index = results
                .iter()
                .position(|result| result.call_id == call.id)
                .ok_or_else(|| {
                    ToolError::new(ErrorCode::InternalError, "a tool call has no result")
                })?;
            ordered.push(results.swap_remove(index));
        }
        if !results.is_empty() {
            return Err(ToolError::new(
                ErrorCode::InternalError,
                "a tool result has no tool call",
            ));
        }
        self.output.push(Message::Assistant {
            thinking: assistant.thinking,
            text: assistant.text,
            tool_calls: assistant.calls,
        });
        if !ordered.is_empty() {
            self.output.push(Message::ToolResults(ordered));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::records::{ThinkingBlock, TurnEndStatus};
    use serde_json::json;

    fn records(bodies: Vec<RecordBody>) -> Vec<TranscriptRecord> {
        bodies
            .into_iter()
            .enumerate()
            .map(|(index, body)| TranscriptRecord {
                seq: index as u64 + 1,
                at_ms: 0,
                model: None,
                body,
            })
            .collect()
    }

    fn user(text: &str, source: UserSource) -> RecordBody {
        RecordBody::User {
            text: text.into(),
            attachments: vec![],
            source,
            answers_call: None,
            config: None,
        }
    }

    fn assistant(text: &str, complete: bool) -> RecordBody {
        RecordBody::Assistant {
            thinking: vec![ThinkingBlock::Thinking {
                text: "t".into(),
                signature: None,
            }],
            text: text.into(),
            complete,
            thinking_ms: None,
            usage: None,
        }
    }

    fn call(id: &str, tool: &str) -> RecordBody {
        RecordBody::ToolCall {
            call_id: id.into(),
            tool: tool.into(),
            arguments: json!({}),
        }
    }

    fn result(id: &str, outcome: ToolOutcome, images: &[&str]) -> RecordBody {
        RecordBody::ToolResult {
            call_id: id.into(),
            outcome,
            output: json!({"ok": id}),
            images: images.iter().map(|name| name.to_string()).collect(),
        }
    }

    fn resolve(name: &str) -> Part {
        Part::Text(format!("[{name}]"))
    }

    #[test]
    fn a_tool_turn_with_interjection_and_answer_projects_in_call_order() {
        let records = records(vec![
            user("start", UserSource::User),
            assistant("", true),
            call("a", "command"),
            call("b", "ask_user"),
            result("a", ToolOutcome::Error, &["shot.png"]),
            RecordBody::User {
                text: "yes".into(),
                attachments: vec![],
                source: UserSource::Answer,
                answers_call: Some("b".into()),
                config: None,
            },
            user("also check logs", UserSource::Interjection),
            assistant("done", true),
            RecordBody::TurnEnd {
                status: TurnEndStatus::Completed,
                error: None,
                cause: None,
            },
        ]);
        let messages = messages(&records, &resolve, 0).unwrap();
        assert_eq!(messages.len(), 5);
        let Message::ToolResults(results) = &messages[2] else {
            panic!("{:?}", messages[2])
        };
        assert_eq!(results[0].call_id, "a");
        assert!(results[0].is_error);
        assert_eq!(
            results[0].content,
            [
                Part::Text("{\"ok\":\"a\"}".into()),
                Part::Text("[shot.png]".into())
            ]
        );
        assert_eq!(results[1].call_id, "b");
        assert_eq!(results[1].content, [Part::Text("yes".into())]);
        assert_eq!(
            messages[3],
            Message::User(vec![Part::Text("also check logs".into())])
        );
        let Message::Assistant { text, thinking, .. } = &messages[4] else {
            panic!()
        };
        assert_eq!(text, "done");
        assert_eq!(thinking.len(), 1);
    }

    #[test]
    fn incomplete_output_rewinds_and_summaries_are_left_out() {
        let records = records(vec![
            user("old", UserSource::User),
            assistant("old answer", true),
            user("kept", UserSource::User),
            RecordBody::Summary {
                text: "they asked old".into(),
                first_seq: 1,
                last_seq: 2,
            },
            assistant("half", false),
            assistant("full", true),
            user("mistake", UserSource::User),
            RecordBody::Rewind { to_seq: 6 },
            RecordBody::User {
                text: "with file".into(),
                attachments: vec!["a.txt".into()],
                source: UserSource::User,
                answers_call: None,
                config: None,
            },
        ]);
        let messages = messages(&records, &resolve, 0).unwrap();
        assert_eq!(
            messages,
            [
                Message::User(vec![Part::Text(format!("{SUMMARY_PREFIX}they asked old"))]),
                Message::User(vec![Part::Text("kept".into())]),
                Message::Assistant {
                    thinking: vec![ThinkingBlock::Thinking {
                        text: "t".into(),
                        signature: None
                    }],
                    text: "full".into(),
                    tool_calls: vec![]
                },
                Message::User(vec![
                    Part::Text("[a.txt]".into()),
                    Part::Text("with file".into())
                ]),
            ]
        );
    }

    #[test]
    fn a_call_without_result_is_an_error() {
        let records = records(vec![
            user("go", UserSource::User),
            assistant("", true),
            call("a", "command"),
            user("next", UserSource::User),
        ]);
        assert_eq!(
            messages(&records, &resolve, 0).unwrap_err().reason,
            "a tool call has no result"
        );
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    use crate::agent::records::ToolOutcome;
    use serde_json::json;

    #[test]
    fn cleared_results_and_older_screenshots_become_placeholders() {
        let mut seq = 0;
        let mut record = |body| {
            seq += 1;
            TranscriptRecord {
                seq,
                at_ms: 0,
                model: None,
                body,
            }
        };
        let call = |id: &str, tool: &str| RecordBody::ToolCall {
            call_id: id.into(),
            tool: tool.into(),
            arguments: json!({"action": "run", "input": {"command": "uname -r"}}),
        };
        let result = |id: &str, images: &[&str]| RecordBody::ToolResult {
            call_id: id.into(),
            outcome: ToolOutcome::Ok,
            output: if id == "a" {
                json!({"exit_code": 0, "stdout": "5.15.223\n", "stderr": ""})
            } else {
                json!(format!("out {id}"))
            },
            images: images.iter().map(|name| name.to_string()).collect(),
        };
        let records = vec![
            record(RecordBody::User {
                text: "go".into(),
                attachments: vec![],
                source: crate::agent::records::UserSource::User,
                answers_call: None,
                config: None,
            }),
            record(RecordBody::Assistant {
                thinking: vec![],
                text: String::new(),
                complete: true,
                thinking_ms: None,
                usage: None,
            }),
            record(call("a", "command")),
            record(call("b", "visual")),
            record(call("c", "visual")),
            record(result("a", &[])),
            record(result("b", &["old.jpg"])),
            record(result("c", &["new.jpg"])),
        ];
        let messages = messages(&records, &|name| Part::Text(format!("<{name}>")), 6).unwrap();
        let Message::ToolResults(results) = &messages[2] else {
            panic!()
        };
        assert_eq!(
            results[0].content,
            [Part::Text(
                "[folded: command run uname -r -> ok; began: 5.15.223; whole output: session read with seq 6]".into()
            )]
        );
        assert_eq!(
            results[1].content,
            [
                Part::Text("out b".into()),
                Part::Text("[an earlier screenshot, no longer shown]".into())
            ]
        );
        assert_eq!(
            results[2].content,
            [Part::Text("out c".into()), Part::Text("<new.jpg>".into())]
        );
    }
}
