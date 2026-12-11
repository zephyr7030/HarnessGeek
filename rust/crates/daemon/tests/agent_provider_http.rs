use daemon::agent::provider::{
    ChatRequest, Failure, Message, Part, StopReason, StreamEvent, complete, http_client,
};
use daemon::agent::settings::{Endpoint, ModelSpec, Protocol, ThinkingStyle};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Serves one HTTP request with `response` and returns the request it received.
async fn serve_once(response: String) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            received.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&received);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if received.len() >= end + 4 + length {
                    break;
                }
            }
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        String::from_utf8(received).unwrap()
    });
    (base, handle)
}

fn sse_response(events: &[&str]) -> String {
    let body: String = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn model(thinking: ThinkingStyle) -> ModelSpec {
    ModelSpec {
        name: "m".into(),
        vision: false,
        thinking,
        thinking_enabled: daemon::agent::settings::DEFAULT_THINKING_ENABLED,
        context_window: 128_000,
        max_output: 8_000,
    }
}

async fn run(
    base: &str,
    protocol: Protocol,
    model: &ModelSpec,
) -> (
    Vec<String>,
    Result<daemon::agent::provider::Completion, daemon::agent::provider::ProviderError>,
) {
    let client = http_client().unwrap();
    let messages = [Message::User(vec![Part::Text("hi".into())])];
    let mut seen = Vec::new();
    let result = complete(
        &client,
        &Endpoint {
            protocol,
            base_url: base,
            api_key: "secret-key",
            model,
        },
        &ChatRequest {
            session_id: "sess-1",
            system: "sys",
            messages: &messages,
            tools: &[],
            thinking: true,
        },
        &mut |event: StreamEvent<'_>| seen.push(format!("{event:?}")),
    )
    .await;
    (seen, result)
}

#[tokio::test]
async fn openai_stream_completes_over_http() {
    let (base, server) = serve_once(sse_response(&[
        r#"{"choices":[{"index":0,"delta":{"reasoning_content":"r"}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"content":"hello"},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#,
        "[DONE]",
    ]))
    .await;
    let model = model(ThinkingStyle::ThinkingType);
    let (seen, result) = run(&format!("{base}/v1/"), Protocol::Openai, &model).await;
    let completion = result.unwrap();
    assert_eq!(seen, ["Thinking(\"r\")", "Text(\"hello\")"]);
    assert_eq!(completion.text, "hello");
    assert_eq!(completion.stop, Some(StopReason::EndTurn));
    assert!(completion.thinking_ms.is_some());
    let request = server.await.unwrap();
    assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-key")
    );
    assert!(request.contains(r#""thinking":{"type":"enabled"}"#));
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("x-opencode-session: sess-1"));
    assert!(lower.contains("user-agent: harnessgeek/"));
}

#[tokio::test]
async fn anthropic_request_uses_its_path_and_headers() {
    let (base, server) = serve_once(sse_response(&[
        r#"{"type":"message_start","message":{"usage":{"input_tokens":4,"output_tokens":0}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"yo"}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}"#,
        r#"{"type":"message_stop"}"#,
    ]))
    .await;
    let model = model(ThinkingStyle::Adaptive);
    let (_, result) = run(&base, Protocol::Anthropic, &model).await;
    assert_eq!(result.unwrap().text, "yo");
    let request = server.await.unwrap().to_ascii_lowercase();
    assert!(request.starts_with("post /v1/messages http/1.1"));
    assert!(request.contains("x-api-key: secret-key"));
    assert!(request.contains("anthropic-version: 2023-06-01"));
}

#[tokio::test]
async fn gemini_request_uses_its_path_and_key_header() {
    let (base, server) = serve_once(sse_response(&[
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"think","thought":true}]}}]}"#,
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"hey"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":1}}"#,
    ]))
    .await;
    let model = model(ThinkingStyle::ThinkingBudget);
    let (seen, result) = run(&format!("{base}/v1beta"), Protocol::Gemini, &model).await;
    let completion = result.unwrap();
    assert_eq!(seen, ["Thinking(\"think\")", "Text(\"hey\")"]);
    assert_eq!(completion.text, "hey");
    assert_eq!(completion.stop, Some(StopReason::EndTurn));
    let request = server.await.unwrap();
    assert!(request.starts_with("POST /v1beta/models/m:streamGenerateContent?alt=sse HTTP/1.1"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("x-goog-api-key: secret-key")
    );
    assert!(request.contains(r#""thinkingConfig":{"includeThoughts":true,"thinkingBudget":-1}"#));
}

#[tokio::test]
async fn rate_limit_is_retryable_with_retry_after() {
    let body = r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#;
    let (base, _server) = serve_once(format!(
        "HTTP/1.1 429 Too Many Requests\r\nretry-after: 7\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ))
    .await;
    let model = model(ThinkingStyle::None);
    let (_, result) = run(&base, Protocol::Anthropic, &model).await;
    let error = result.unwrap_err();
    assert_eq!(error.failure, Failure::RateLimit);
    assert!(error.retryable && error.never_ran);
    assert_eq!(error.retry_after, Some(Duration::from_secs(7)));
    assert!(error.message.contains("slow down"), "{}", error.message);
}

#[tokio::test]
async fn bad_request_is_fatal() {
    let body = r#"{"error":{"message":"unknown model"}}"#;
    let (base, _server) = serve_once(format!(
        "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ))
    .await;
    let model = model(ThinkingStyle::None);
    let (_, result) = run(&base, Protocol::Openai, &model).await;
    let error = result.unwrap_err();
    assert_eq!(error.failure, Failure::InvalidRequest);
    assert!(!error.retryable);
    assert!(error.message.contains("unknown model"));
}

#[tokio::test]
async fn a_stream_cut_midway_keeps_the_partial_text() {
    let (base, _server) = serve_once(sse_response(&[
        r#"{"choices":[{"index":0,"delta":{"content":"half"}}]}"#,
    ]))
    .await;
    let model = model(ThinkingStyle::None);
    let (_, result) = run(&base, Protocol::Openai, &model).await;
    let error = result.unwrap_err();
    assert_eq!(error.failure, Failure::Stream);
    assert!(error.retryable);
    assert_eq!(error.partial.text, "half");
}

#[tokio::test]
async fn a_style_of_the_other_protocol_is_refused_before_any_request() {
    let model = model(ThinkingStyle::Adaptive);
    let (_, result) = run("http://127.0.0.1:9", Protocol::Openai, &model).await;
    assert!(!result.unwrap_err().retryable);
}
