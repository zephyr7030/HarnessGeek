use daemon::agent::records::{FileChange, RecordBody, ThinkingBlock, ToolOutcome, TranscriptRecord, TurnEndStatus, TurnRunConfig, Usage, UserSource};
use daemon::agent::tool_inputs::{WEB_SEARCH_OPERATION, WebSearchInput, WebSearchResult};
use daemon::host::link::LinkFrame;
use daemon::id::UuidV4;
use serde_json::{Value, json};

fn round_trip<T>(value: &T, wire: Value)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_value(value).unwrap(), wire);
    assert_eq!(&serde_json::from_value::<T>(wire).unwrap(), value);
}

#[test]
fn link_frames_are_tagged_by_kind() {
    round_trip(
        &LinkFrame::Request {
            id: 7,
            operation: "status".into(),
            payload: json!({}),
        },
        json!({"kind": "request", "id": 7, "operation": "status", "payload": {}}),
    );
    round_trip(
        &LinkFrame::Response {
            id: 7,
            payload: json!({"ok": true}),
        },
        json!({"kind": "response", "id": 7, "payload": {"ok": true}}),
    );
    let session = UuidV4::parse("0b8a1c52-4c55-4a4b-9a3e-3f4d2c1b0a99").unwrap();
    round_trip(
        &LinkFrame::Event {
            session_id: Some(session),
            seq: 3,
            event: "text_delta".into(),
            payload: json!({"text": "hi"}),
        },
        json!({"kind": "event", "session_id": "0b8a1c52-4c55-4a4b-9a3e-3f4d2c1b0a99", "seq": 3,
               "event": "text_delta", "payload": {"text": "hi"}}),
    );
    round_trip(
        &LinkFrame::Event {
            session_id: None,
            seq: 1,
            event: "sessions_changed".into(),
            payload: json!({}),
        },
        json!({"kind": "event", "session_id": null, "seq": 1, "event": "sessions_changed", "payload": {}}),
    );
    round_trip(
        &LinkFrame::ReverseRequest {
            id: 1,
            operation: WEB_SEARCH_OPERATION.into(),
            payload: serde_json::to_value(WebSearchInput { query: "x".into() }).unwrap(),
        },
        json!({"kind": "reverse_request", "id": 1, "operation": "web_search", "payload": {"query": "x"}}),
    );
    round_trip(
        &LinkFrame::ReverseResponse {
            id: 1,
            payload: json!([]),
        },
        json!({"kind": "reverse_response", "id": 1, "payload": []}),
    );
}

#[test]
fn browser_search_results_are_an_array_with_the_skill_schema() {
    round_trip(
        &vec![WebSearchResult {
            title: "Result".into(),
            url: "https://example.com/".into(),
            snippet: "Summary".into(),
        }],
        json!([{"title":"Result", "url":"https://example.com/", "snippet":"Summary"}]),
    );
}

#[test]
fn link_frames_reject_unknown_kinds_and_fields() {
    for frame in [
        json!({"kind": "push", "id": 1}),
        json!({"kind": "response", "id": 1, "payload": {}, "extra": 1}),
        json!({"id": 1, "operation": "status"}),
    ] {
        assert!(serde_json::from_value::<LinkFrame>(frame).is_err());
    }
    let defaulted: LinkFrame =
        serde_json::from_value(json!({"kind": "request", "id": 2, "operation": "status"})).unwrap();
    assert_eq!(
        defaulted,
        LinkFrame::Request {
            id: 2,
            operation: "status".into(),
            payload: Value::Null
        }
    );
}

fn record(seq: u64, model: Option<&str>, body: RecordBody) -> TranscriptRecord {
    TranscriptRecord {
        seq,
        at_ms: 1_764_000_000_000,
        model: model.map(str::to_owned),
        body,
    }
}

#[test]
fn transcript_records_keep_their_wire_shape() {
    round_trip(
        &record(
            1,
            None,
            RecordBody::User {
                text: "fix it".into(),
                attachments: vec![],
                source: UserSource::User,
                answers_call: None,
                config: Some(TurnRunConfig {
                    agent: "geek".into(),
                    model: Some("ds/flash".into()),
                    thinking: Some(true),
                }),
            },
        ),
        json!({"seq": 1, "at_ms": 1_764_000_000_000_i64,
               "body": {"kind": "user", "text": "fix it", "source": "user",
                        "config": {"agent": "geek", "model": "ds/flash", "thinking": true}}}),
    );
    round_trip(
        &record(
            2,
            Some("anthropic/claude-sonnet-5-5"),
            RecordBody::Assistant {
                thinking: vec![
                    ThinkingBlock::Thinking {
                        text: "plan".into(),
                        signature: Some("sig".into()),
                    },
                    ThinkingBlock::Redacted {
                        data: "opaque".into(),
                    },
                ],
                text: "done".into(),
                complete: true,
                thinking_ms: Some(1200),
                usage: Some(Usage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cache_read_tokens: 0,
                }),
            },
        ),
        json!({"seq": 2, "at_ms": 1_764_000_000_000_i64, "model": "anthropic/claude-sonnet-5-5",
               "body": {"kind": "assistant",
                        "thinking": [{"type": "thinking", "text": "plan", "signature": "sig"},
                                     {"type": "redacted", "data": "opaque"}],
                        "text": "done", "complete": true, "thinking_ms": 1200,
                        "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 0}}}),
    );
    round_trip(
        &record(
            3,
            None,
            RecordBody::User {
                text: "yes".into(),
                attachments: vec![],
                source: UserSource::Answer,
                answers_call: Some("call_1".into()),
                config: None,
            },
        ),
        json!({"seq": 3, "at_ms": 1_764_000_000_000_i64,
               "body": {"kind": "user", "text": "yes", "source": "answer", "answers_call": "call_1"}}),
    );
    round_trip(
        &record(
            4,
            None,
            RecordBody::ToolResult {
                call_id: "call_2".into(),
                outcome: ToolOutcome::Cancelled,
                output: json!("cancelled"),
                images: vec![],
            },
        ),
        json!({"seq": 4, "at_ms": 1_764_000_000_000_i64,
               "body": {"kind": "tool_result", "call_id": "call_2", "outcome": "cancelled", "output": "cancelled"}}),
    );
    round_trip(
        &record(
            5,
            None,
            RecordBody::Diff {
                call_id: "call_3".into(),
                path: "/sdcard/a.sh".into(),
                change: FileChange::Text {
                    diff: "@@".into(),
                    added: 6,
                    removed: 2,
                },
            },
        ),
        json!({"seq": 5, "at_ms": 1_764_000_000_000_i64,
               "body": {"kind": "diff", "call_id": "call_3", "path": "/sdcard/a.sh",
                        "change": {"type": "text", "diff": "@@", "added": 6, "removed": 2}}}),
    );
    round_trip(
        &record(
            6,
            None,
            RecordBody::TurnEnd {
                status: TurnEndStatus::Completed,
                error: None,
                cause: None,
            },
        ),
        json!({"seq": 6, "at_ms": 1_764_000_000_000_i64, "body": {"kind": "turn_end", "status": "completed"}}),
    );
    round_trip(
        &record(
            7,
            None,
            RecordBody::TurnEnd {
                status: TurnEndStatus::Failed,
                error: Some("model API returned 401: bad key".into()),
                cause: Some("auth".into()),
            },
        ),
        json!({"seq": 7, "at_ms": 1_764_000_000_000_i64, "body": {"kind": "turn_end", "status": "failed", "error": "model API returned 401: bad key", "cause": "auth"}}),
    );
    assert!(
        serde_json::from_value::<TranscriptRecord>(
            json!({"seq": 1, "at_ms": 0, "body": {"kind": "rewind", "to_seq": 0, "x": 1}})
        )
        .is_err()
    );
}
