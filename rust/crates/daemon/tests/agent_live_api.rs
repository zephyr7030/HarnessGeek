//! Calls a real model API. Skipped unless `HG_LIVE_BASE_URL`, `HG_LIVE_API_KEY`,
//! `HG_LIVE_MODEL` and `HG_LIVE_PROTOCOL` (`openai` or `anthropic`) are set; `HG_LIVE_THINKING`
//! names the thinking style (default `none`). Run with `--ignored --nocapture`.

use daemon::agent::provider::{
    ChatRequest, Completion, Message, Part, StopReason, StreamEvent, ToolResult, ToolSpec,
    complete, http_client,
};
use daemon::agent::settings::{Endpoint, ModelSpec, Protocol, ThinkingStyle};
use serde_json::json;

struct Live {
    base_url: String,
    api_key: String,
    protocol: Protocol,
    spec: ModelSpec,
    session_id: String,
}

fn parse<T: serde::de::DeserializeOwned>(name: &str, default: &str) -> T {
    serde_json::from_value(json!(
        std::env::var(name).unwrap_or_else(|_| default.into())
    ))
    .unwrap_or_else(|_| panic!("{name} is invalid"))
}

fn live() -> Live {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    Live {
        base_url: var("HG_LIVE_BASE_URL"),
        api_key: var("HG_LIVE_API_KEY"),
        protocol: parse("HG_LIVE_PROTOCOL", "openai"),
        session_id: uuid::Uuid::new_v4().to_string(),
        spec: ModelSpec {
            name: var("HG_LIVE_MODEL"),
            vision: false,
            thinking: parse("HG_LIVE_THINKING", "none"),
            thinking_enabled: daemon::agent::settings::DEFAULT_THINKING_ENABLED,
            context_window: 128_000,
            max_output: 4_096,
        },
    }
}

async fn ask(live: &Live, messages: &[Message], tools: &[ToolSpec], thinking: bool) -> Completion {
    let client = http_client().unwrap();
    let mut deltas = 0;
    let completion = complete(
        &client,
        &Endpoint {
            protocol: live.protocol,
            base_url: &live.base_url,
            api_key: &live.api_key,
            model: &live.spec,
        },
        &ChatRequest {
            session_id: &live.session_id,
            system: "You are a terse assistant. Use tools when they are offered for the question.",
            messages,
            tools,
            thinking,
        },
        &mut |_: StreamEvent<'_>| deltas += 1,
    )
    .await
    .unwrap_or_else(|error| panic!("{:?}: {}", error.failure, error.message));
    println!(
        "stop={:?} deltas={deltas} thinking_blocks={} thinking_ms={:?} usage={:?} text={:?} calls={:?}",
        completion.stop,
        completion.thinking.len(),
        completion.thinking_ms,
        completion.usage,
        completion.text,
        completion.tool_calls
    );
    completion
}

#[tokio::test]
#[ignore = "calls a real model API"]
async fn live_text_and_tool_round_trip() {
    let live = live();
    let thinking = live.spec.thinking != ThinkingStyle::None;
    let first = vec![Message::User(vec![Part::Text(
        "Reply with the word pong.".into(),
    )])];
    let reply = ask(&live, &first, &[], thinking).await;
    assert_eq!(reply.stop, Some(StopReason::EndTurn));
    assert!(reply.text.to_lowercase().contains("pong"));
    assert!(reply.usage.is_some_and(|usage| usage.input_tokens > 0));

    let tools = [ToolSpec {
        name: "device_battery".into(),
        description: "Returns the phone's battery level in percent.".into(),
        input_schema: json!({"type": "object", "properties": {"unit": {"type": "string", "enum": ["percent"]}}, "required": ["unit"]}),
    }];
    let mut messages = vec![Message::User(vec![Part::Text(
        "What is my phone's battery level? Use the tool.".into(),
    )])];
    let call = ask(&live, &messages, &tools, thinking).await;
    assert_eq!(call.stop, Some(StopReason::ToolUse));
    assert_eq!(call.tool_calls[0].name, "device_battery");
    let call_id = call.tool_calls[0].id.clone();
    messages.push(Message::Assistant {
        thinking: call.thinking,
        text: call.text,
        tool_calls: call.tool_calls,
    });
    messages.push(Message::ToolResults(vec![ToolResult {
        call_id,
        content: vec![Part::Text("{\"percent\": 73}".into())],
        is_error: false,
    }]));
    // Thinking from the tool turn goes back with it, as DeepSeek requires.
    let answer = ask(&live, &messages, &tools, thinking).await;
    assert_eq!(answer.stop, Some(StopReason::EndTurn));
    assert!(answer.text.contains("73"));
}

#[tokio::test]
#[ignore = "calls a real model API"]
async fn live_projected_tools_are_accepted() {
    let live = live();
    let tools = daemon::agent::tools::tool_specs().unwrap();
    let messages = vec![Message::User(vec![Part::Text(
        "List the files in /sdcard/Download with a shell command.".into(),
    )])];
    let reply = ask(
        &live,
        &messages,
        &tools,
        live.spec.thinking != ThinkingStyle::None,
    )
    .await;
    assert_eq!(reply.stop, Some(StopReason::ToolUse));
    let call = &reply.tool_calls[0];
    assert_eq!(call.name, "command");
    assert_eq!(call.arguments["action"], "run");
    assert!(
        call.arguments["input"]["command"]
            .as_str()
            .unwrap()
            .contains("/sdcard/Download")
    );
    assert!(call.arguments["input"].get("run_as").is_none());
}

/// After a summary, or after thinking was off, earlier assistant tool turns carry no
/// reasoning_content; DeepSeek requires it for tool turns of the current exchange only.
#[tokio::test]
#[ignore = "calls a real model API"]
async fn live_history_without_reasoning_is_accepted() {
    use daemon::agent::provider::ToolCall;
    let live = live();
    let tools = daemon::agent::tools::tool_specs().unwrap();
    let messages = vec![
        Message::User(vec![Part::Text(
            "Summary of the earlier conversation:\nThe user asked for the Android version; it is 17.".into(),
        )]),
        Message::User(vec![Part::Text("Check the kernel version.".into())]),
        Message::Assistant {
            thinking: vec![],
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_1".into(),
                name: "command".into(),
                arguments: json!({"action": "run", "input": {"command": "uname -r"}}),
            }],
        },
        Message::ToolResults(vec![ToolResult {
            call_id: "call_1".into(),
            content: vec![Part::Text("{\"stdout\": \"6.6.30-android15\"}".into())],
            is_error: false,
        }]),
    ];
    let reply = ask(&live, &messages, &tools, true).await;
    assert!(reply.text.contains("6.6.30") || !reply.tool_calls.is_empty());
}
