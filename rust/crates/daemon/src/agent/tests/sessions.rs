use crate::agent::backend::{Backend, TestBackend, ToolCallError};
use crate::agent::message::{SessionNotification, SessionNotificationKind};
use crate::agent::tool_inputs::{WebSearchInput, WebSearchResult};
use crate::agent::{Agent, AgentEvents, DeviceFacts, TurnDeviceFacts};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::id::UuidV4;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct FakeTools {
    calls: Mutex<Vec<Value>>,
}

impl TestBackend for FakeTools {
    fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError> {
        self.calls.lock().unwrap().push(json!({"tool": tool, "action": action, "input": input}));
        Ok(match (tool, action) {
            ("command", "run")
                if input["command"].as_str().is_some_and(|command| command.starts_with("exec /system/bin/sh ")) =>
            {
                json!({"task_id": "search", "state": "queued"})
            }
            ("command", "run") => json!({"task_id": "t1", "state": "queued"}),
            ("filesystem", "write") => {
                std::fs::write(input["target"]["value"].as_str().unwrap(), input["content"].as_str().unwrap()).unwrap();
                json!({"bytes_written": 1})
            }
            ("task_control", "get") if input["task_id"] == "search" => {
                json!({"task_id": "search", "state": "completed", "result": {"exit_code": 0,
                    "stdout": r#"[{"title":"Skill result","url":"https://example.com/skill","snippet":"Search skill"}]"#}})
            }
            ("task_control", "get") => {
                json!({"task_id": "t1", "state": "completed", "result": {"exit_code": 0, "stdout": "uid=0(root)"}})
            }
            _ => json!({}),
        })
    }

    fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), ToolError> {
        unreachable!()
    }

    fn web_search(&self, input: WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError> {
        self.calls.lock().unwrap().push(json!({"tool":"browser_search", "query":input.query}));
        Ok(vec![WebSearchResult {
            title: "Browser result".into(),
            url: "https://example.com/browser".into(),
            snippet: "Frontend browser".into(),
        }])
    }
}

struct Device;

impl Device {
    fn fixed() -> DeviceFacts {
        DeviceFacts {
            device: "Test phone".into(),
            android: "17 (SDK 37)".into(),
            system: "LineageOS 24.0".into(),
            root_manager: "KernelSU".into(),
            timezone: "UTC".into(),
        }
    }
    fn turn() -> TurnDeviceFacts {
        TurnDeviceFacts { time: "now".into(), ..TurnDeviceFacts::default() }
    }
}

/// Session, sequence number, event name and payload of one emitted event.
type Emitted = (Option<String>, u64, String, Value);

#[derive(Default)]
struct Sink {
    events: Mutex<Vec<Emitted>>,
    notices: Mutex<Vec<SessionNotification>>,
}

impl Sink {
    fn events(self: &Arc<Self>) -> AgentEvents {
        let emit = self.clone();
        let notify = self.clone();
        AgentEvents {
            emit: Box::new(move |session, seq, event, payload| emit.emit(session, seq, event, payload)),
            notify: Box::new(move |notice| notify.notify(notice)),
            activity_changed: Box::new(|| {}),
            screen_overlay: Box::new(|_| {}),
        }
    }

    fn emit(&self, session: Option<&UuidV4>, seq: u64, event: &str, payload: Value) {
        self.events.lock().unwrap().push((session.map(|id| id.as_str().to_owned()), seq, event.to_owned(), payload));
    }

    fn notify(&self, notice: SessionNotification) {
        self.notices.lock().unwrap().push(notice);
    }
}

/// An OpenAI-compatible server answering each request with the next scripted SSE body and
/// keeping the request bodies.
fn serve(replies: Vec<Vec<&'static str>>) -> (String, Arc<Mutex<Vec<String>>>) {
    serve_with_title(replies, None)
}

fn serve_with_title(
    replies: Vec<Vec<&'static str>>,
    title: Option<Vec<&'static str>>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    serve_script(replies, title, None)
}

fn serve_script(
    replies: Vec<Vec<&'static str>>,
    mut title: Option<Vec<&'static str>>,
    mut first_reply: Option<std::sync::mpsc::Receiver<()>>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&bodies);
    std::thread::spawn(move || {
        let mut replies: std::collections::VecDeque<_> = replies.into();
        while !replies.is_empty() || title.is_some() {
            let (mut stream, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            let mut buffer = [0_u8; 65536];
            let request = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert_ne!(read, 0, "request ended before its body arrived");
                received.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&received).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length: usize = text[..end]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if received.len() >= end + 4 + length {
                        break text[end + 4..].to_owned();
                    }
                }
            };
            let reply = if request.contains("Return only a short title") { title.take() } else { replies.pop_front() };
            let Some(reply) = reply else {
                write!(stream, "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .unwrap();
                continue;
            };
            seen.lock().unwrap().push(request);
            if let Some(ready) = first_reply.take() {
                ready.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            if reply.is_empty() {
                write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
                continue;
            }
            let body: String = reply.iter().map(|event| format!("data: {event}\n\n")).collect();
            write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    (base, bodies)
}

#[test]
fn the_list_reads_closed_sessions_and_survives_a_broken_one() {
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let create = || host.handle("sessions.create", &json!({})).unwrap().unwrap()["id"].as_str().unwrap().to_owned();
    let (good, broken) = (create(), create());
    let transcript = |id: &str| dir.join(format!("data/sessions/{id}/transcript.jsonl"));
    std::fs::write(
        transcript(&good),
        "{\"seq\":1,\"at_ms\":77,\"body\":{\"kind\":\"user\",\"text\":\"hi\",\"source\":\"automation\"}}
",
    )
    .unwrap();
    std::fs::write(
        transcript(&broken),
        "garbage
{\"seq\":1}
",
    )
    .unwrap();
    let list = host.handle("sessions.list", &json!({})).unwrap().unwrap();
    let find =
        |id: &str| list["sessions"].as_array().unwrap().iter().find(|session| session["id"] == id).unwrap().clone();
    assert_eq!(find(&good)["updated_ms"], 77);
    assert_eq!(find(&good)["source"], "automation");
    assert_eq!(find(&broken)["error"], "transcript has a corrupt record");
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn renaming_or_removing_a_provider_moves_or_clears_its_references() {
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap().unwrap();
    let provider = |name: &str| {
        json!({"name": name, "protocol": "openai", "base_url": "http://x", "models": [
            {"name": "m", "vision": false, "thinking": "none", "context_window": 1000, "max_output": 100},
        ]})
    };
    let mut first = provider("a");
    first["api_key"] = json!("secret");
    call("providers.set", json!({"providers": [first]}));
    let mut settings = call("settings.get", json!({}))["settings"].clone();
    settings["default_model"] = json!("a/m");
    call("settings.set", json!({"settings": settings}));
    let id = call("sessions.create", json!({"model": "a/m"}))["id"].as_str().unwrap().to_owned();
    let session_model = || call("sessions.list", json!({}))["sessions"][0]["model"].clone();

    let mut renamed = provider("b");
    renamed["renamed_from"] = json!("a");
    call("providers.set", json!({"providers": [renamed]}));
    assert_eq!(call("settings.get", json!({}))["settings"]["default_model"], "b/m");
    assert_eq!(session_model(), "b/m");
    // The key stored under the old name stays with the provider.
    assert_eq!(call("providers.get", json!({}))["providers"][0]["api_key_set"], true);

    call("providers.set", json!({"providers": []}));
    assert!(call("settings.get", json!({}))["settings"]["default_model"].is_null());
    assert!(session_model().is_null());
    let _ = id;
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

fn scratch() -> PathBuf {
    let path = std::env::temp_dir().join(format!("harnessgeek-host-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(path.join("module/agents")).unwrap();
    std::fs::write(path.join("module/agents/geek.md"), "---\nname: geek\nthinking: true\n---\nBe brief.\n").unwrap();
    std::fs::create_dir_all(path.join("data")).unwrap();
    path
}

fn wait_idle(host: &Arc<Agent>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while host.busy() {
        assert!(Instant::now() < deadline, "the run did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn web_search_uses_the_highest_priority_enabled_skill_and_only_falls_back_when_none_exist() {
    const SEARCH: &str = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"s1","type":"function","function":{"name":"web_search","arguments":"{\"query\":\"O'Reilly & sample\"}"}}]},"finish_reason":"tool_calls"}]}"#;
    const REPLY: &str = r#"{"choices":[{"index":0,"delta":{"content":"Done."},"finish_reason":"stop"}]}"#;
    let (base_url, bodies) = serve((0..4).flat_map(|_| [vec![SEARCH, "[DONE]"], vec![REPLY, "[DONE]"]]).collect());
    let dir = scratch();
    let workspace = dir.join("workspace");
    let local_skill = workspace.join(".agents/skills/z-local");
    for (skill_path, name) in [(&local_skill, "z-local"), (&dir.join("data/skills/a-user"), "a-user")] {
        std::fs::create_dir_all(skill_path).unwrap();
        std::fs::write(
            skill_path.join("SKILL.md"),
            format!("---\nname: {name}\nweb_search: search.sh\n---\nSearch.\n"),
        )
        .unwrap();
        std::fs::write(skill_path.join("search.sh"), "#!/system/bin/sh\n").unwrap();
    }
    std::fs::write(
        dir.join("module/agents/geek.md"),
        format!("---\nname: geek\nworkspace: {}\n---\nBe brief.\n", json!(workspace)),
    )
    .unwrap();
    let runtime = Arc::new(FakeTools { calls: Mutex::default() });
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(runtime.clone()),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap().unwrap();
    call(
        "providers.set",
        json!({"providers": [{"name":"p", "protocol":"openai", "base_url":base_url, "api_key":"key", "models":[{"name":"m", "vision":false, "thinking":"none", "context_window":100000, "max_output":8000}]}]}),
    );
    let id = call("sessions.create", json!({"title":"Search"}))["id"].clone();
    let search = || {
        call("chat.send", json!({"id":id, "text":"Search"}));
        wait_idle(&host);
    };
    search();
    std::fs::remove_file(local_skill.join("search.sh")).unwrap();
    search();
    let mut settings = call("settings.get", json!({}))["settings"].clone();
    settings["disabled_skills"] = json!(["z-local"]);
    call("settings.set", json!({"settings":settings}));
    search();
    settings["disabled_skills"] = json!(["z-local", "a-user"]);
    call("settings.set", json!({"settings":settings}));
    search();

    let calls = runtime.calls.lock().unwrap();
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0]["input"]["cwd"], json!(local_skill.canonicalize().unwrap()));
    assert_eq!(calls[2]["input"]["cwd"], json!(dir.join("data/skills/a-user").canonicalize().unwrap()));
    assert!(calls[0]["input"]["command"].as_str().unwrap().ends_with(" 'O'\\''Reilly & sample'"));
    assert_eq!(calls[4], json!({"tool":"browser_search", "query":"O'Reilly & sample"}));
    let first: Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert!(first["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == "web_search"));
    let snapshot = call("session.snapshot", json!({"id":id}));
    let results: Vec<_> =
        snapshot["records"].as_array().unwrap().iter().filter(|r| r["body"]["kind"] == "tool_result").collect();
    assert_eq!(results[0]["body"]["output"][0]["url"], "https://example.com/skill");
    assert_eq!(results[1]["body"]["outcome"], "error");
    assert_eq!(results[2]["body"]["output"][0]["title"], "Skill result");
    assert_eq!(results[3]["body"]["output"][0]["url"], "https://example.com/browser");
    drop(calls);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_message_runs_a_tool_turn_end_to_end() {
    let (base_url, bodies) = serve(vec![
        vec![
            r#"{"choices":[{"index":0,"delta":{"reasoning_content":"check id"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"command","arguments":"{\"action\":\"run\",\"input\":{\"command\":\"id\"}}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ],
        vec![r#"{"choices":[{"index":0,"delta":{"content":"You are root."},"finish_reason":"stop"}]}"#, "[DONE]"],
    ]);
    let dir = scratch();
    let runtime = Arc::new(FakeTools { calls: Mutex::default() });
    let sink = Arc::new(Sink::default());
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(runtime.clone()),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation").unwrap();

    assert!(host.handle("chat.unknown", &json!({})).is_none());
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "secret",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "context_window": 1000000, "max_output": 8000}],
        }]}),
    );
    let providers = call("providers.get", json!({}));
    assert_eq!(providers["providers"][0]["api_key_set"], true);
    assert!(!providers.to_string().contains("secret"));
    // Saving again without a key keeps the stored one.
    let mut resend = providers["providers"].clone();
    resend[0].as_object_mut().unwrap().remove("api_key_set");
    call("providers.set", json!({"providers": resend}));

    let id = call("sessions.create", json!({}))["id"].as_str().unwrap().to_owned();
    assert_eq!(call("chat.send", json!({"id": id, "text": "who am I?"}))["accepted"], true);
    wait_idle(&host);

    let snapshot = call("session.snapshot", json!({"id": id}));
    let kinds: Vec<&str> =
        snapshot["records"].as_array().unwrap().iter().map(|record| record["body"]["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant", "tool_call", "tool_result", "assistant", "turn_end"]);
    assert_eq!(snapshot["state"], "idle");
    assert_eq!(snapshot["records"][4]["body"]["text"], "You are root.");
    assert_eq!(snapshot["records"][1]["model"], "ds/flash");
    assert_eq!(
        *sink.notices.lock().unwrap(),
        [SessionNotification {
            session_id: UuidV4::parse(id.clone()).unwrap(),
            kind: SessionNotificationKind::Completed,
        }]
    );

    let calls = runtime.calls.lock().unwrap();
    assert_eq!(calls[0]["input"]["run_as"], "root");
    assert_eq!(calls[0]["input"]["as_task"], true);
    assert_eq!(calls[1]["tool"], "task_control");

    let bodies = bodies.lock().unwrap();
    let first: Value = serde_json::from_str(&bodies[0]).unwrap();
    assert!(first["messages"][0]["content"].as_str().unwrap().starts_with("You are HarnessGeek"));
    assert!(first["messages"][0]["content"].as_str().unwrap().contains("Be brief."));
    assert!(first["messages"][1]["content"].to_string().contains("<environment>"));
    assert_eq!(first["thinking"]["type"], "enabled");
    let second: Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(second["messages"][2]["reasoning_content"], "check id");

    let events = sink.events.lock().unwrap();
    assert!(events.iter().any(|(session, _, event, payload)| session.as_deref() == Some(&id)
        && event == "delta"
        && payload["kind"] == "thinking"));
    let record_seqs: Vec<u64> =
        events.iter().filter(|(_, _, event, _)| event == "record").map(|(_, seq, ..)| *seq).collect();
    assert_eq!(record_seqs, [1, 2, 3, 4, 5, 6]);
    assert!(events.iter().any(|(session, _, event, _)| session.is_none() && event == "sessions_changed"));
    let list = call("sessions.list", json!({}));
    assert_eq!(list["sessions"][0]["source"], "user");
    assert_eq!(list["sessions"][0]["title"], "who am I?");
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_first_completed_turn_generates_a_title_separately() {
    check_first_title(
        vec![r#"{"choices":[{"index":0,"delta":{"content":"Suggested title."},"finish_reason":"stop"}]}"#, "[DONE]"],
        Some("Suggested title"),
    );
}

#[test]
fn the_default_title_survives_a_failed_title_request() {
    check_first_title(Vec::new(), None);
}

fn check_first_title(title_reply: Vec<&'static str>, expected: Option<&str>) {
    let (base_url, bodies) = serve_with_title(
        vec![vec![r#"{"choices":[{"index":0,"delta":{"content":"Ready."},"finish_reason":"stop"}]}"#, "[DONE]"]],
        Some(title_reply),
    );
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |op: &str, payload: Value| host.handle(op, &payload).unwrap().unwrap();
    call(
        "providers.set",
        json!({"providers":[{"name":"p","protocol":"openai","base_url":base_url,"api_key":"test",
        "models":[{"name":"m","vision":false,"thinking":"thinking_type","context_window":20000,"max_output":1024}]}]}),
    );
    let id = call("sessions.create", json!({}))["id"].clone();
    call("chat.send", json!({"id":id,"text":"First message"}));
    wait_idle(&host);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Arc::strong_count(&host) > 1 {
        assert!(Instant::now() < deadline, "title request did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let snapshot = call("session.snapshot", json!({"id":id}));
    assert_eq!(snapshot["meta"]["title"], expected.unwrap_or("First message"));
    assert_eq!(snapshot["meta"].get("title_origin"), expected.map(|_| json!("generated")).as_ref());
    let records = snapshot["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    let requests = bodies.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let title_request: Value = serde_json::from_str(&requests[1]).unwrap();
    assert!(title_request.get("tools").is_none());
    assert_eq!(title_request["thinking"]["type"], "disabled");
    // The opening message alone, as plain text: the reply's language must not steer the title.
    assert_eq!(title_request["messages"][1]["content"], "First message");
    drop(requests);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_session_without_providers_fails_with_its_reason() {
    let dir = scratch();
    let sink = Arc::new(Sink::default());
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let id = host.handle("sessions.create", &json!({})).unwrap().unwrap()["id"].as_str().unwrap().to_owned();
    host.handle("chat.send", &json!({"id": id, "text": "hi"})).unwrap().unwrap();
    wait_idle(&host);
    let snapshot = host.handle("session.snapshot", &json!({"id": id})).unwrap().unwrap();
    let last = snapshot["records"].as_array().unwrap().last().unwrap();
    assert_eq!(last["body"]["kind"], "turn_end");
    assert_eq!(last["body"]["error"], "no model is configured");
    assert_eq!(
        *sink.notices.lock().unwrap(),
        [SessionNotification { session_id: UuidV4::parse(id.clone()).unwrap(), kind: SessionNotificationKind::Failed }]
    );
    // A message larger than a page comes cut, so the page still fits a link frame.
    host.handle("chat.send", &json!({"id": id, "text": "x".repeat(3_000_000)})).unwrap().unwrap();
    wait_idle(&host);
    let snapshot = host.handle("session.snapshot", &json!({"id": id})).unwrap().unwrap();
    assert!(snapshot.to_string().len() < 2 * 1024 * 1024);
    let records = snapshot["records"].as_array().unwrap();
    assert_eq!(records.last().unwrap()["body"]["kind"], "turn_end");
    assert_eq!(snapshot["more"], true);
    // The large message leads the next page, where it is the first record and comes cut.
    let older = host.handle("session.snapshot", &json!({"id": id, "before_seq": records[0]["seq"]})).unwrap().unwrap();
    assert!(older.to_string().len() < 2 * 1024 * 1024);
    let older = older["records"].as_array().unwrap();
    assert_eq!(older.last().unwrap()["cut"], true);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_write_is_recorded_as_a_diff() {
    let dir = scratch();
    let file = dir.join("backup.sh");
    std::fs::write(
        &file,
        "keep=3
echo done
",
    )
    .unwrap();
    let arguments = json!({"action": "write", "input": {"mode": "replace", "target": {"type": "path", "value": file.display().to_string()}, "content": "keep=7
echo done
"}}).to_string();
    let first = format!(
        r#"{{"choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"w1","type":"function","function":{{"name":"filesystem","arguments":{}}}}}]}},"finish_reason":"tool_calls"}}]}}"#,
        serde_json::to_string(&arguments).unwrap()
    );
    let first: &'static str = Box::leak(first.into_boxed_str());
    let (base_url, _) = serve(vec![
        vec![first, "[DONE]"],
        vec![r#"{"choices":[{"index":0,"delta":{"content":"Changed."},"finish_reason":"stop"}]}"#, "[DONE]"],
    ]);
    let sink = Arc::new(Sink::default());
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation").unwrap();
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    );
    let id = call("sessions.create", json!({}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "keep 7 backups"}));
    wait_idle(&host);
    let snapshot = call("session.snapshot", json!({"id": id}));
    let diff =
        snapshot["records"].as_array().unwrap().iter().find(|record| record["body"]["kind"] == "diff").unwrap().clone();
    assert_eq!(diff["body"]["change"], json!({"type": "text", "added": 1, "removed": 1}));
    let full = call("session.record", json!({"id": id, "seq": diff["seq"]}));
    assert!(full["body"]["change"]["diff"].as_str().unwrap().contains(
        "-keep=3
+keep=7"
    ));
    let pushed = sink
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|(_, _, event, payload)| event == "record" && payload["body"]["kind"] == "diff")
        .unwrap()
        .3
        .clone();
    assert!(pushed["body"]["change"].get("diff").is_none());
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_turn_can_load_a_skill_and_start_another_conversation() {
    let dir = scratch();
    std::fs::create_dir_all(dir.join("module/skills/toolkit")).unwrap();
    std::fs::write(
        dir.join("module/skills/toolkit/SKILL.md"),
        "---\nname: toolkit\ndescription: Toolkit usage\n---\nUse rg for search.\n",
    )
    .unwrap();
    let (base_url, bodies) = serve(vec![
        vec![
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"s1","type":"function","function":{"name":"skill","arguments":"{\"input\":{\"name\":\"toolkit\"}}"}},{"index":1,"id":"s2","type":"function","function":{"name":"session","arguments":"{\"action\":\"create\",\"input\":{\"prompt\":\"check storage\",\"title\":\"Storage\"}}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ],
        vec![r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#, "[DONE]"],
        vec![r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#, "[DONE]"],
    ]);
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation").unwrap();
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    );
    let parent = call("sessions.create", json!({}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": parent, "text": "go"}));
    // The child starts while the parent runs; wait for both.
    std::thread::sleep(Duration::from_millis(200));
    wait_idle(&host);
    let sessions = call("sessions.list", json!({}))["sessions"].as_array().unwrap().clone();
    assert_eq!(sessions.len(), 2);
    let child = sessions.iter().find(|session| session["id"] != parent.as_str()).unwrap();
    assert_eq!(child["source"], "session");
    assert_eq!(child["title"], "Storage");
    let snapshot = call("session.snapshot", json!({"id": parent}));
    let records = snapshot["records"].as_array().unwrap();
    let results: Vec<&Value> = records.iter().filter(|record| record["body"]["kind"] == "tool_result").collect();
    assert_eq!(results[0]["body"]["outcome"], "ok");
    assert!(results[0]["body"]["output"].as_str().unwrap().contains("Use rg for search."));
    assert_eq!(results[1]["body"]["output"]["id"], child["id"]);
    let child_snapshot = call("session.snapshot", json!({"id": child["id"]}));
    let kinds: Vec<&str> = child_snapshot["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["body"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["user", "assistant", "turn_end"]);
    // The skill list and the new tools reach the model.
    let first: Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert!(first["messages"][0]["content"].as_str().unwrap().contains("- toolkit: Toolkit usage"));
    let names: Vec<&str> =
        first["tools"].as_array().unwrap().iter().map(|tool| tool["function"]["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"skill") && names.contains(&"session") && names.contains(&"fetch"));
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_answer_for_a_question_no_longer_open_is_refused() {
    let dir = scratch();
    let sink = Arc::new(Sink::default());
    let ask = |call_id: &str, question: &str| -> &'static str {
        Box::leak(
            format!(
                r#"{{"choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"{call_id}","type":"function","function":{{"name":"ask_user","arguments":"{{\"question\":\"{question}\"}}"}}}}]}},"finish_reason":"tool_calls"}}]}}"#
            )
            .into_boxed_str(),
        )
    };
    let (base_url, _) = serve(vec![vec![ask("q1", "First?"), "[DONE]"], vec![ask("q2", "Second?"), "[DONE]"]]);
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation");
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    )
    .unwrap();
    let id = call("sessions.create", json!({})).unwrap()["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "ask twice"})).unwrap();
    wait_idle(&host);
    let before_edit = call("session.snapshot", json!({"id": id})).unwrap();
    let refused = call("chat.edit", json!({"id": id, "seq": 1, "text": "replacement"})).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RevisionConflict);
    assert_eq!(call("session.snapshot", json!({"id": id})).unwrap(), before_edit);
    let question =
        SessionNotification { session_id: UuidV4::parse(id.clone()).unwrap(), kind: SessionNotificationKind::Question };
    assert_eq!(sink.notices.lock().unwrap().as_slice(), std::slice::from_ref(&question));
    assert!(host.permits_notice(&question).unwrap());
    let mut settings = call("settings.get", json!({})).unwrap()["settings"].clone();
    settings["notifications"] = json!(false);
    call("settings.set", json!({"settings": settings})).unwrap();
    assert!(!host.permits_notice(&question).unwrap());
    call("chat.answer", json!({"id": id, "text": "one", "call_id": "q1"})).unwrap();
    wait_idle(&host);
    // The first answer sent again arrives after the second question: it is refused, not
    // recorded as the second one's answer.
    let refused = call("chat.answer", json!({"id": id, "text": "one", "call_id": "q1"})).unwrap_err();
    assert_eq!(refused.code, ErrorCode::StaleReference);
    let answers: Vec<Value> = call("session.snapshot", json!({"id": id})).unwrap()["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["body"]["source"] == "answer")
        .map(|record| record["body"]["answers_call"].clone())
        .collect();
    assert_eq!(answers, [json!("q1")]);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_queued_answer_does_not_trigger_a_question_notification() {
    let dir = scratch();
    let sink = Arc::new(Sink::default());
    let (send_question, first_reply) = std::sync::mpsc::channel();
    let (base_url, bodies) = serve_script(
        vec![
            vec![
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"q1","type":"function","function":{"name":"ask_user","arguments":"{\"question\":\"Proceed?\"}"}}]},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
            vec![r#"{"choices":[{"index":0,"delta":{"content":"Continuing."},"finish_reason":"stop"}]}"#, "[DONE]"],
        ],
        None,
        Some(first_reply),
    );
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap().unwrap();
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    );
    let id = call("sessions.create", json!({"title":"Test"}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id":id, "text":"Start"}));
    let deadline = Instant::now() + Duration::from_secs(5);
    while bodies.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the first model request did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    call("chat.send", json!({"id":id, "text":"Please proceed"}));
    send_question.send(()).unwrap();
    wait_idle(&host);
    let snapshot = call("session.snapshot", json!({"id":id}));
    assert_eq!(snapshot["records"].as_array().unwrap().last().unwrap()["body"]["status"], "completed");
    assert_eq!(
        *sink.notices.lock().unwrap(),
        [SessionNotification { session_id: UuidV4::parse(id).unwrap(), kind: SessionNotificationKind::Completed }]
    );
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_picked_on_the_phone_reaches_the_model_as_its_path() {
    let dir = scratch();
    let picked = dir.join("picked");
    std::fs::create_dir_all(picked.join("b")).unwrap();
    std::fs::write(picked.join("a.txt"), "hello").unwrap();
    std::fs::write(picked.join("C.md"), "# c").unwrap();
    let (base_url, bodies) = serve(vec![vec![
        r#"{"choices":[{"index":0,"delta":{"content":"read it"},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]]);
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation");
    // Folders first, then files, each by name whatever its case.
    let listing = call("files.list", json!({"path": picked.to_str().unwrap()})).unwrap();
    let names: Vec<&str> =
        listing["entries"].as_array().unwrap().iter().map(|entry| entry["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["b", "a.txt", "C.md"]);
    assert_eq!(listing["entries"][0]["dir"], true);
    assert_eq!(listing["entries"][1]["size"], 5);
    for index in 0..512 {
        std::fs::write(picked.join(format!("z{index:03}.txt")), "").unwrap();
    }
    let first_page = call("files.list", json!({"path": picked})).unwrap();
    let second_page = call("files.list", json!({"path": picked, "after": first_page["next"]})).unwrap();
    assert_eq!(first_page["entries"].as_array().unwrap().len(), 512);
    assert_eq!(first_page["entries"][511]["name"], "z508.txt");
    assert_eq!(
        second_page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["z509.txt", "z510.txt", "z511.txt"]
    );
    assert!(second_page["next"].is_null());
    assert!(call("files.list", json!({"path": "relative"})).is_err());

    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": true, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    )
    .unwrap();
    let id = call("sessions.create", json!({})).unwrap()["id"].as_str().unwrap().to_owned();
    let file = picked.join("a.txt").to_str().unwrap().to_owned();
    let missing = picked.join("gone.txt").to_str().unwrap().to_owned();
    let refused = call("chat.send", json!({"id": id, "text": "read this", "attachments": [missing]})).unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    call("chat.send", json!({"id": id, "text": "read this", "attachments": [file]})).unwrap();
    wait_idle(&host);
    let request: Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert!(
        request["messages"].to_string().contains(&format!("[attached file: {}]", file.replace('\\', "\\\\"))),
        "{request}"
    );
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_refused_regeneration_keeps_the_model() {
    let dir = scratch();
    // One reply only: the second turn's request finds no server and keeps retrying.
    let (base_url, _) =
        serve(vec![vec![r#"{"choices":[{"index":0,"delta":{"content":"first"},"finish_reason":"stop"}]}"#, "[DONE]"]]);
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation");
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000},
                   {"name": "pro", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    )
    .unwrap();
    let id = call("sessions.create", json!({"model": "ds/flash"})).unwrap()["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "one"})).unwrap();
    wait_idle(&host);
    let reply = call("session.snapshot", json!({"id": id})).unwrap()["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["body"]["kind"] == "assistant")
        .unwrap()["seq"]
        .clone();
    let before = call("session.snapshot", json!({"id": id})).unwrap();
    let refused = call("chat.regenerate", json!({"id": id, "seq": reply, "model": "ds/deleted"})).unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(call("session.snapshot", json!({"id": id})).unwrap(), before);

    call("chat.send", json!({"id": id, "text": "two"})).unwrap();
    let refused = call("chat.regenerate", json!({"id": id, "seq": reply, "model": "ds/pro"})).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RevisionConflict);
    let sessions = call("sessions.list", json!({})).unwrap()["sessions"].clone();
    assert_eq!(sessions[0]["model"], "ds/flash");
    call("chat.stop", json!({"id": id})).unwrap();
    wait_idle(&host);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_turn_can_delete_another_conversation_but_not_its_own() {
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation").unwrap();
    let id = |reply: Value| reply["id"].as_str().unwrap().to_owned();
    let other = id(call("sessions.create", json!({})));
    let parent = id(call("sessions.create", json!({})));
    let delete = |call_id: &str, target: &str| -> &'static str {
        Box::leak(
            format!(
                r#"{{"choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"{call_id}","type":"function","function":{{"name":"session","arguments":"{{\"action\":\"delete\",\"input\":{{\"id\":\"{target}\"}}}}"}}}}]}},"finish_reason":"tool_calls"}}]}}"#
            )
            .into_boxed_str(),
        )
    };
    let (base_url, _) = serve(vec![
        vec![delete("d1", &other), "[DONE]"],
        vec![delete("d2", &parent), "[DONE]"],
        vec![r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#, "[DONE]"],
    ]);
    call(
        "providers.set",
        json!({"providers": [{"name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
        "models": [{"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]}]}),
    );
    call("chat.send", json!({"id": parent, "text": "clean up"}));
    wait_idle(&host);
    let sessions = call("sessions.list", json!({}))["sessions"].as_array().unwrap().clone();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], parent.as_str());
    let snapshot = call("session.snapshot", json!({"id": parent}));
    let results: Vec<&Value> = snapshot["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["body"]["kind"] == "tool_result")
        .collect();
    assert_eq!(results[0]["body"]["outcome"], "ok");
    assert_eq!(results[1]["body"]["outcome"], "error");
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn manual_compaction_and_a_provider_switch_summarize_the_history() {
    let reply = |text: &'static str| -> Vec<&'static str> {
        let event: &'static str = Box::leak(
            format!(r#"{{"choices":[{{"index":0,"delta":{{"content":"{text}"}},"finish_reason":"stop"}}]}}"#)
                .into_boxed_str(),
        );
        vec![event, "[DONE]"]
    };
    let (base_url, bodies) = serve(vec![
        reply("first answer"),
        reply("SUMMARY ONE"),
        reply("second answer"),
        reply("SUMMARY TWO"),
        reply("third answer"),
    ]);
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).expect("known operation").unwrap();
    let model =
        json!([{"name": "m", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 8000}]);
    call(
        "providers.set",
        json!({"providers": [
            {"name": "a", "protocol": "openai", "base_url": base_url, "api_key": "k", "models": model},
            {"name": "b", "protocol": "openai", "base_url": base_url, "api_key": "k", "models": model},
        ]}),
    );
    let id = call("sessions.create", json!({}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "remember 42"}));
    wait_idle(&host);
    call("sessions.compact", json!({"id": id}));
    std::thread::sleep(Duration::from_millis(50));
    wait_idle(&host);
    call("chat.send", json!({"id": id, "text": "what number?"}));
    wait_idle(&host);
    // Switching provider summarizes everything before the new turn.
    call("sessions.configure", json!({"id": id, "model": "b/m"}));
    call("chat.send", json!({"id": id, "text": "and now?"}));
    wait_idle(&host);

    let bodies = bodies.lock().unwrap();
    let summary_request: Value = serde_json::from_str(&bodies[1]).unwrap();
    assert!(summary_request["messages"][0]["content"].as_str().unwrap().starts_with("Summarize the conversation"));
    assert!(summary_request["messages"][1]["content"].as_str().unwrap().contains("User: remember 42"));
    assert!(summary_request.get("tools").is_none());
    let after_compaction: Value = serde_json::from_str(&bodies[2]).unwrap();
    let messages = after_compaction["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert!(messages[1]["content"].as_str().unwrap().contains("SUMMARY ONE"));
    assert!(messages[2]["content"].to_string().contains("what number?"));
    let switch_summary: Value = serde_json::from_str(&bodies[3]).unwrap();
    let rendered = switch_summary["messages"][1]["content"].as_str().unwrap();
    assert!(rendered.contains("Earlier summary:\nSUMMARY ONE") && rendered.contains("what number?"));
    assert!(!rendered.contains("and now?"));
    let after_switch: Value = serde_json::from_str(&bodies[4]).unwrap();
    let messages = after_switch["messages"].as_array().unwrap();
    assert!(messages[1]["content"].as_str().unwrap().contains("SUMMARY TWO"));
    assert!(messages.last().unwrap()["content"].to_string().contains("and now?"));
    let snapshot = call("session.snapshot", json!({"id": id}));
    assert_eq!(
        snapshot["records"].as_array().unwrap().iter().filter(|record| record["body"]["kind"] == "summary").count(),
        2
    );
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn regenerate_and_edit_void_the_old_turn_and_run_again() {
    let reply = |text: &'static str| {
        vec![
            Box::leak(
                format!(r#"{{"choices":[{{"index":0,"delta":{{"content":"{text}"}},"finish_reason":"stop"}}]}}"#)
                    .into_boxed_str(),
            ) as &'static str,
            "[DONE]",
        ]
    };
    let (base_url, bodies) = serve(vec![reply("one"), reply("two"), reply("again"), reply("three")]);
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [
                {"name": "flash", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 1000},
                {"name": "pro", "vision": false, "thinking": "none", "context_window": 100000, "max_output": 1000},
            ],
        }]}),
    )
    .unwrap();
    let id = call("sessions.create", json!({})).unwrap()["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "a"})).unwrap();
    wait_idle(&host);
    let effective = |host: &Arc<Agent>| {
        let snapshot = host.handle("session.snapshot", &json!({"id": id})).unwrap().unwrap();
        let records = snapshot["records"].as_array().unwrap().clone();
        // Snapshots hold only the records that still count: no rewind, nothing it voided.
        assert!(records.iter().all(|record| record["body"]["kind"] != "rewind"));
        let seqs: Vec<u64> = records.iter().map(|record| record["seq"].as_u64().unwrap()).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        records
    };
    let first = effective(&host);
    assert_eq!(first[1]["body"]["text"], "one");

    // A user message is not a reply, and a reply is not a user message.
    assert!(call("chat.regenerate", json!({"id": id, "seq": 1})).is_err());
    assert!(call("chat.edit", json!({"id": id, "seq": 2, "text": "x"})).is_err());

    call("chat.regenerate", json!({"id": id, "seq": 2, "model": "ds/pro"})).unwrap();
    wait_idle(&host);
    let regenerated = effective(&host);
    let texts: Vec<&str> = regenerated.iter().filter_map(|record| record["body"]["text"].as_str()).collect();
    assert_eq!(texts, ["a", "two"]);
    assert_eq!(regenerated[1]["model"], "ds/pro");
    // The turn now belongs to the model it was regenerated with: a retry keeps it.
    call("chat.retry", json!({"id": id})).unwrap();
    wait_idle(&host);

    let message = effective(&host)[0]["seq"].as_u64().unwrap();
    call("chat.edit", json!({"id": id, "seq": message, "text": "b"})).unwrap();
    wait_idle(&host);
    let edited = effective(&host);
    let texts: Vec<&str> = edited.iter().filter_map(|record| record["body"]["text"].as_str()).collect();
    assert_eq!(texts, ["b", "three"]);

    let bodies = bodies.lock().unwrap();
    let second: Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(second["model"], "pro");
    assert!(!bodies[1].contains("\"one\""));
    let retried: Value = serde_json::from_str(&bodies[2]).unwrap();
    assert_eq!(retried["model"], "pro");
    let third: Value = serde_json::from_str(&bodies[3]).unwrap();
    let sent = third["messages"].to_string();
    assert!(sent.contains("\"b\"") && !sent.contains("\"two\""), "{sent}");
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_uploaded_attachment_goes_with_the_message() {
    let (base_url, bodies) =
        serve(vec![vec![r#"{"choices":[{"index":0,"delta":{"content":"seen"},"finish_reason":"stop"}]}"#, "[DONE]"]]);
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "context_window": 100000, "max_output": 1000}],
        }]}),
    )
    .unwrap();
    let id = call("sessions.create", json!({})).unwrap()["id"].as_str().unwrap().to_owned();
    let upload = call("attachments.begin", json!({"id": id, "name": "../my notes.txt"})).unwrap()["upload"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(upload.starts_with("att-") && upload.ends_with("-_my_notes.txt"), "{upload}");
    // "hello " and "world" in two chunks; a chunk that skips ahead is refused.
    call("attachments.append", json!({"id": id, "upload": upload, "offset": 0, "data": "aGVsbG8g"})).unwrap();
    assert!(call("attachments.append", json!({"id": id, "upload": upload, "offset": 3, "data": "d29ybGQ="})).is_err());
    call("attachments.append", json!({"id": id, "upload": upload, "offset": 6, "data": "d29ybGQ="})).unwrap();
    // Not finished yet: it cannot be sent.
    assert!(call("chat.send", json!({"id": id, "text": "read it", "attachments": [upload]})).is_err());
    assert_eq!(call("attachments.finish", json!({"id": id, "upload": upload})).unwrap()["name"], upload.as_str());
    assert!(call("attachments.begin", json!({"id": id, "upload": "../../x"})).is_err());
    call("chat.send", json!({"id": id, "text": "read it", "attachments": [upload]})).unwrap();
    wait_idle(&host);

    let path = dir.join("data/sessions").join(&id).join("blobs").join(&upload);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world");
    let snapshot = call("session.snapshot", json!({"id": id})).unwrap();
    assert_eq!(snapshot["records"][0]["body"]["attachments"][0], upload.as_str());
    let body = bodies.lock().unwrap()[0].clone();
    assert!(body.contains("[attached file: "), "{body}");

    // Storage: a screenshot beside the attachment, counted and cleared by kind.
    let screenshot = path.with_file_name(format!("{}.png", uuid::Uuid::new_v4().simple()));
    std::fs::write(&screenshot, b"png!").unwrap();
    let usage = call("storage.usage", json!({})).unwrap();
    assert_eq!(usage["attachments"], json!({"bytes": 11, "files": 1}));
    assert_eq!(usage["screenshots"], json!({"bytes": 4, "files": 1}));
    assert_eq!(usage["conversations"]["files"], 1);
    let cleared = call("storage.clear", json!({"kind": "screenshots"})).unwrap();
    assert_eq!(cleared["removed"], json!({"bytes": 4, "files": 1}));
    assert!(path.exists() && !screenshot.exists());
    assert!(call("storage.clear", json!({"kind": "everything"})).is_err());
    // An upload the App gave up an hour ago is cleared with the attachments; one under way is not.
    let begun = |name: &str| call("attachments.begin", json!({"id": id, "name": name})).unwrap()["upload"].clone();
    let abandoned = path.with_file_name(format!("{}.part", begun("old.txt").as_str().unwrap()));
    let current = path.with_file_name(format!("{}.part", begun("new.txt").as_str().unwrap()));
    std::fs::File::options()
        .write(true)
        .open(&abandoned)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(7_200))
        .unwrap();
    let cleared = call("storage.clear", json!({"kind": "attachments"})).unwrap();
    assert_eq!(cleared["removed"]["files"], 2);
    assert!(!path.exists() && !abandoned.exists() && current.exists());
    // A provider that cannot be reached answers the model list with its failure class.
    let listed =
        call("providers.models", json!({"protocol": "openai", "base_url": "http://127.0.0.1:9/v1", "api_key": "k"}))
            .unwrap();
    assert_eq!(listed["models"], json!([]));
    assert_eq!(listed["failure"]["cause"], "network");
    call("storage.clear", json!({"kind": "conversations"})).unwrap();
    assert_eq!(call("sessions.list", json!({})).unwrap()["sessions"], json!([]));
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn screenshot_expiry_keeps_the_transcript_and_image_attachments() {
    use crate::agent::message::{SESSION_BLOBS_CHANGED, SESSION_IMAGE};
    use crate::agent::records::{RecordBody, ToolOutcome, UserSource};
    use crate::agent::store::SessionStore;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use std::time::SystemTime;

    let dir = scratch();
    let sink = Arc::new(Sink::default());
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        sink.events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    let id: UuidV4 = serde_json::from_value(call("sessions.create", json!({})).unwrap()["id"].clone()).unwrap();
    let store = SessionStore::new(&dir.join("data"));
    let blobs = store.blobs(&id);
    let expired = format!("{}.jpg", uuid::Uuid::new_v4().simple());
    let fresh = format!("{}.webp", uuid::Uuid::new_v4().simple());
    let photo = "img-abcd1234-picture.gif";
    let file = "att-abcd1234-picture.png";
    let bytes = vec![0xA5; 600_000];
    for (name, content) in
        [(expired.as_str(), b"old".as_slice()), (fresh.as_str(), bytes.as_slice()), (photo, b"photo"), (file, b"file")]
    {
        std::fs::write(blobs.join(name), content).unwrap();
    }
    let now = SystemTime::now();
    for (name, days) in [(&expired[..], 3), (&fresh[..], 1), (photo, 3), (file, 3)] {
        std::fs::File::options()
            .write(true)
            .open(blobs.join(name))
            .unwrap()
            .set_modified(now - Duration::from_secs(days * 86_400))
            .unwrap();
    }

    let mut transcript = store.open_transcript(&id).unwrap();
    let user_seq = transcript
        .append(
            0,
            None,
            RecordBody::User {
                text: "Keep this text".into(),
                attachments: vec![photo.into(), file.into(), "/screen.png".into()],
                source: UserSource::User,
                answers_call: None,
                config: None,
            },
        )
        .unwrap()
        .seq;
    transcript
        .append(
            1,
            None,
            RecordBody::ToolCall {
                call_id: "observe".into(),
                tool: "visual".into(),
                arguments: json!({"action": "observe"}),
            },
        )
        .unwrap();
    let result_seq = transcript
        .append(
            2,
            None,
            RecordBody::ToolResult {
                call_id: "observe".into(),
                outcome: ToolOutcome::Ok,
                output: json!({"text": "Keep this result"}),
                images: vec![expired.clone(), fresh.clone()],
            },
        )
        .unwrap()
        .seq;
    drop(transcript);

    let snapshot = || call("session.snapshot", json!({"id": id})).unwrap();
    let read =
        |seq, index, offset| call(SESSION_IMAGE, json!({"id": id, "seq": seq, "index": index, "offset": offset}));
    let decode = |reply: &Value| STANDARD.decode(reply["data"].as_str().unwrap()).unwrap();
    let before = snapshot();
    assert_eq!(decode(&read(result_seq, 0, 0).unwrap()), b"old");
    assert_eq!(decode(&read(user_seq, 0, 0).unwrap()), b"photo");
    for index in [1, 2] {
        assert_eq!(read(user_seq, index, 0).unwrap_err().code, ErrorCode::NotFound);
    }
    let first = read(result_seq, 1, 0).unwrap();
    assert_eq!(first["total_bytes"], bytes.len());
    let mut read_bytes = decode(&first);
    assert!(!read_bytes.is_empty() && read_bytes.len() < bytes.len());
    read_bytes.extend(decode(&read(result_seq, 1, read_bytes.len()).unwrap()));
    assert_eq!(read_bytes, bytes);
    assert_eq!(read(result_seq, 1, bytes.len()).unwrap_err().code, ErrorCode::InvalidArgument);

    let mut settings = call("settings.get", json!({})).unwrap()["settings"].clone();
    settings["screenshot_retention_days"] = json!(2);
    call("settings.set", json!({"settings": settings})).unwrap();
    host.expire_screenshots().unwrap();
    host.expire_screenshots().unwrap();
    let due = host.next_screenshot_expiry().unwrap().unwrap();
    assert!(
        due.duration_since(now + Duration::from_secs(86_400)).unwrap_or_else(|earlier| earlier.duration())
            < Duration::from_secs(1)
    );
    assert!(!blobs.join(&expired).exists());
    assert!(blobs.join(&fresh).exists() && blobs.join(photo).exists() && blobs.join(file).exists());
    assert_eq!(read(result_seq, 0, 0).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(snapshot()["records"], before["records"]);
    assert_eq!(sink.events.lock().unwrap().iter().filter(|event| event.2 == SESSION_BLOBS_CHANGED).count(), 1,);
    call("storage.clear", json!({"kind": "attachments"})).unwrap();
    assert_eq!(read(user_seq, 0, 0).unwrap_err().code, ErrorCode::NotFound);
    assert!(blobs.join(&fresh).exists());
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_deleted_agent_cannot_fall_back_to_the_default() {
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call("agents.save", json!({"text": "---\nname: limited\ntools: []\n---\nKeep tools disabled.\n"})).unwrap();
    let id = call("sessions.create", json!({"agent": "limited"})).unwrap()["id"].clone();
    call("agents.delete", json!({"name": "limited"})).unwrap();

    let denied = call("chat.send", json!({"id": id, "text": "Keep the original tool policy."})).unwrap_err();
    assert_eq!(denied.code, ErrorCode::NotFound);
    assert_eq!(denied.reason, "the session's agent does not exist");
    let snapshot = call("session.snapshot", json!({"id": id})).unwrap();
    assert_eq!(snapshot["meta"]["agent"], "limited");
    assert_eq!(snapshot["records"], json!([]));
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stopping_manual_compaction_keeps_the_transcript_intact() {
    use crate::agent::records::{RecordBody, TurnEndStatus, UserSource};
    use crate::agent::store::SessionStore;

    let dir = scratch();
    let (release, hold) = std::sync::mpsc::channel();
    let (base_url, requests) = serve_script(
        vec![vec![r#"{"choices":[{"index":0,"delta":{"content":"summary"},"finish_reason":"stop"}]}"#, "[DONE]"]],
        None,
        Some(hold),
    );
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap().unwrap();
    call(
        "providers.set",
        json!({"providers": [{"name":"ds", "protocol":"openai",
        "base_url":base_url, "api_key":"k", "models":[{"name":"flash",
        "vision":false, "thinking":"none", "context_window":100000, "max_output":8000}]}]}),
    );
    let id: UuidV4 = serde_json::from_value(call("sessions.create", json!({"title":"manual"}))["id"].clone()).unwrap();
    let mut transcript = SessionStore::new(&dir.join("data")).open_transcript(&id).unwrap();
    for at in 1..=2 {
        transcript
            .append(
                at,
                None,
                RecordBody::User {
                    text: format!("Earlier message {at}"),
                    attachments: Vec::new(),
                    source: UserSource::User,
                    answers_call: None,
                    config: None,
                },
            )
            .unwrap();
        transcript
            .append(at, None, RecordBody::TurnEnd { status: TurnEndStatus::Completed, error: None, cause: None })
            .unwrap();
    }
    drop(transcript);
    let snapshot = || call("session.snapshot", json!({"id":id}))["records"].clone();
    let before = snapshot();
    assert_eq!(call("sessions.compact", json!({"id":id}))["accepted"], true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while requests.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the summary request did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(call("chat.stop", json!({"id":id}))["accepted"], true);
    release.send(()).unwrap();
    wait_idle(&host);
    assert_eq!(snapshot(), before);
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn t2_queued_turn_keeps_its_admitted_config_when_session_is_reconfigured() {
    use std::io::{Read, Write};
    use std::sync::{Condvar, Mutex as StdMutex};

    let dir = scratch();
    let gate = Arc::new((StdMutex::new(false), Condvar::new()));
    let hit_count = Arc::new(StdMutex::new(0usize));
    let captured = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let gate_srv = Arc::clone(&gate);
    let hits_srv = Arc::clone(&hit_count);
    let cap_srv = Arc::clone(&captured);
    std::thread::spawn(move || {
        // Answer holder turns, S5 turns, and background title-generation requests until dropped.
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let gate_c = Arc::clone(&gate_srv);
            let hits_c = Arc::clone(&hits_srv);
            let cap_c = Arc::clone(&cap_srv);
            std::thread::spawn(move || {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 65536];
                let body_text = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert_ne!(read, 0);
                    received.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&received).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if received.len() >= end + 4 + length {
                            break text[end + 4..].to_owned();
                        }
                    }
                };
                let parsed: Value = serde_json::from_str(&body_text).unwrap();
                let is_holder = body_text.contains("\"hold-slot\"");
                if is_holder {
                    {
                        let mut count = hits_c.lock().unwrap();
                        *count += 1;
                    }
                    let (lock, cvar) = &*gate_c;
                    let mut open = lock.lock().unwrap();
                    while !*open {
                        open = cvar.wait(open).unwrap();
                    }
                } else if !body_text.contains("Return only a short title") {
                    cap_c.lock().unwrap().push((body_text, parsed));
                }
                let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                )
                .unwrap();
            });
        }
    });

    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call("agents.save", json!({"text": "---\nname: alpha\n---\nALPHA_PROMPT_MARKER\n"})).unwrap();
    call("agents.save", json!({"text": "---\nname: beta\n---\nBETA_PROMPT_MARKER\n"})).unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [
                {"name": "flash", "vision": false, "thinking": "thinking_type", "thinking_enabled": true, "context_window": 100000, "max_output": 1000},
                {"name": "pro", "vision": false, "thinking": "thinking_type", "thinking_enabled": false, "context_window": 100000, "max_output": 1000},
            ],
        }]}),
    )
    .unwrap();

    // Occupy all 4 concurrency slots.
    for _ in 0..4 {
        let holder = call("sessions.create", json!({"agent": "alpha", "model": "ds/flash"})).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        call("chat.send", json!({"id": holder, "text": "hold-slot"})).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while *hit_count.lock().unwrap() < 4 {
        assert!(Instant::now() < deadline, "holder turns did not start");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Enqueue S5 with alpha + ds/flash + thinking=true.
    let s5 = call("sessions.create", json!({"agent": "alpha", "model": "ds/flash"})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call("chat.send", json!({"id": s5, "text": "queued-turn"})).unwrap();

    // Verify admitted config was captured immediately on the opening user record.
    let snap = call("session.snapshot", json!({"id": s5})).unwrap();
    assert_eq!(snap["records"][0]["body"]["config"], json!({"agent": "alpha", "model": "ds/flash", "thinking": true}));

    // Reconfigure S5 while it is still queued waiting for a permit.
    call("sessions.configure", json!({"id": s5, "agent": "beta", "model": "ds/pro"})).unwrap();

    // Release the 4 slots and wait for S5 to finish its queued turn.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    wait_idle(&host);

    // Now start a second turn on S5; it should pick up the new configuration.
    call("chat.send", json!({"id": s5, "text": "next-turn"})).unwrap();
    wait_idle(&host);

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 2, "expected 2 S5 requests, got {}", reqs.len());
    assert_eq!(reqs[0].1["model"], "flash");
    assert_eq!(reqs[0].1["thinking"], json!({"type": "enabled"}));
    assert!(reqs[0].0.contains("ALPHA_PROMPT_MARKER"));

    assert_eq!(reqs[1].1["model"], "pro");
    assert_eq!(reqs[1].1["thinking"], json!({"type": "disabled"}));
    assert!(reqs[1].0.contains("BETA_PROMPT_MARKER"));

    drop(host);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn t2_waiting_turn_resumes_with_opening_config_and_legacy_record_uses_meta() {
    use crate::agent::records::{RecordBody, UserSource};
    use crate::agent::store::SessionStore;

    let dir = scratch();
    let (release, hold) = std::sync::mpsc::channel();
    let ask_sse = vec![
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"q1","function":{"name":"ask_user","arguments":"{\"question\":\"Pick?\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ];
    let ok_sse = vec![r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#, "[DONE]"];
    let (base_url, bodies) = serve_script(vec![ask_sse, ok_sse.clone(), ok_sse.clone(), ok_sse], None, Some(hold));
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call("agents.save", json!({"text": "---\nname: alpha\n---\nALPHA_MARKER\n"})).unwrap();
    call("agents.save", json!({"text": "---\nname: beta\n---\nBETA_MARKER\n"})).unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [
                {"name": "flash", "vision": false, "thinking": "thinking_type", "thinking_enabled": true, "context_window": 100000, "max_output": 1000},
                {"name": "pro", "vision": false, "thinking": "thinking_type", "thinking_enabled": false, "context_window": 100000, "max_output": 1000},
            ],
        }]}),
    )
    .unwrap();

    // 1) Start turn with alpha + ds/flash (thinking_enabled = true).
    let s1 = call("sessions.create", json!({"agent": "alpha", "model": "ds/flash"})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call("chat.send", json!({"id": s1, "text": "ask me"})).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while bodies.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "first request never arrived");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Reconfigure session while the turn is running (before it pauses in Waiting).
    call("sessions.configure", json!({"id": s1, "agent": "beta", "model": "ds/pro"})).unwrap();
    release.send(()).unwrap();
    wait_idle(&host);
    assert_eq!(call("session.snapshot", json!({"id": s1})).unwrap()["state"], "waiting");

    // Answering the waiting question must still use the opening turn's config (alpha/flash/true).
    call("chat.answer", json!({"id": s1, "text": "Yes"})).unwrap();
    wait_idle(&host);

    // Once the turn completes, a brand new turn uses the reconfigured meta (beta/pro/false).
    call("chat.send", json!({"id": s1, "text": "after-wait"})).unwrap();
    wait_idle(&host);

    // 2) Legacy transcript without `config` falls back to session meta when answering.
    let store = SessionStore::new(&dir.join("data"));
    let legacy_meta: crate::agent::store::SessionMeta = serde_json::from_value(json!({
        "title": "Legacy",
        "agent": "beta",
        "model": "ds/pro",
        "thinking": false,
        "created_ms": 1,
    }))
    .unwrap();
    let s2 = store.create(&legacy_meta).unwrap();
    {
        let mut transcript = store.open_transcript(&s2).unwrap();
        transcript
            .append(
                1,
                None,
                RecordBody::User {
                    text: "legacy open".into(),
                    attachments: Vec::new(),
                    source: UserSource::User,
                    answers_call: None,
                    config: None,
                },
            )
            .unwrap();
        transcript
            .append(
                2,
                Some("ds/flash".into()),
                RecordBody::Assistant {
                    thinking: Vec::new(),
                    text: String::new(),
                    complete: true,
                    thinking_ms: None,
                    usage: None,
                },
            )
            .unwrap();
        transcript
            .append(
                3,
                Some("ds/flash".into()),
                RecordBody::ToolCall {
                    call_id: "q_old".into(),
                    tool: "ask_user".into(),
                    arguments: json!({"question": "Old?"}),
                },
            )
            .unwrap();
    }
    call("chat.answer", json!({"id": s2.as_str(), "text": "Legacy answer", "call_id": "q_old"})).unwrap();
    wait_idle(&host);

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 4, "expected 4 requests, got {}", sent.len());
    let req1: Value = serde_json::from_str(&sent[1]).unwrap();
    assert_eq!(req1["model"], "flash");
    assert_eq!(req1["thinking"], json!({"type": "enabled"}));
    assert!(sent[1].contains("ALPHA_MARKER"));

    let req2: Value = serde_json::from_str(&sent[2]).unwrap();
    assert_eq!(req2["model"], "pro");
    assert_eq!(req2["thinking"], json!({"type": "disabled"}));
    assert!(sent[2].contains("BETA_MARKER"));

    let req3: Value = serde_json::from_str(&sent[3]).unwrap();
    assert_eq!(req3["model"], "pro");
    assert_eq!(req3["thinking"], json!({"type": "disabled"}));
    assert!(sent[3].contains("BETA_MARKER"));

    drop(host);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_interjection_with_an_attachment_is_recorded_and_sent_to_the_model() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Condvar;

    let dir = scratch();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let hit_count = Arc::new(Mutex::new(0usize));
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());

    let gate_s = Arc::clone(&gate);
    let hits_s = Arc::clone(&hit_count);
    let bodies_s = Arc::clone(&bodies);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let gate_c = Arc::clone(&gate_s);
            let hits_c = Arc::clone(&hits_s);
            let bodies_c = Arc::clone(&bodies_s);
            std::thread::spawn(move || {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 65536];
                let body_text = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert_ne!(read, 0);
                    received.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&received).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if received.len() >= end + 4 + length {
                            break text[end + 4..].to_owned();
                        }
                    }
                };
                if body_text.contains("Return only a short title") {
                    let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Title\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                        sse.len()
                    )
                    .unwrap();
                    return;
                }
                let seq = {
                    let mut guard = hits_c.lock().unwrap();
                    *guard += 1;
                    *guard
                };
                if seq == 1 {
                    let (lock, cvar) = &*gate_c;
                    let mut open = lock.lock().unwrap();
                    while !*open {
                        open = cvar.wait(open).unwrap();
                    }
                }
                bodies_c.lock().unwrap().push(body_text);
                let reply = if seq == 1 { "first" } else { "saw image" };
                let sse = format!(
                    "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{reply}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                )
                .unwrap();
            });
        }
    });

    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": true, "thinking": "thinking_type", "context_window": 100000, "max_output": 1000}],
        }]}),
    )
    .unwrap();

    let id = call("sessions.create", json!({"model": "ds/flash"})).unwrap()["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "start"})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while *hit_count.lock().unwrap() < 1 {
        assert!(Instant::now() < deadline, "first turn request did not start");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Minimal valid 1x1 transparent PNG.
    const PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
    let upload =
        call("attachments.begin", json!({"id": id, "name": "interject.png", "image": true})).unwrap()["upload"]
            .as_str()
            .unwrap()
            .to_owned();
    call("attachments.append", json!({"id": id, "upload": upload, "offset": 0, "data": PNG_B64})).unwrap();
    call("attachments.finish", json!({"id": id, "upload": upload})).unwrap();

    let interject = call("chat.send", json!({"id": id, "text": "look at this", "attachments": [upload]})).unwrap();
    assert_eq!(interject["accepted"], true);

    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    wait_idle(&host);

    let snap = call("session.snapshot", json!({"id": id})).unwrap();
    let records = snap["records"].as_array().unwrap();
    assert!(records.iter().any(|record| {
        record["body"]["kind"] == "user"
            && record["body"]["source"] == "interjection"
            && record["body"]["text"] == "look at this"
            && record["body"]["attachments"] == json!([upload])
    }));

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 2, "expected 2 requests, got {}", sent.len());
    assert!(sent[1].contains("look at this"));
    assert!(sent[1].contains("image_url"));

    drop(host);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn o3_per_model_thinking_switch_defaults_and_ignores_legacy_agent_thinking() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = scratch();
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());

    let bodies_s = Arc::clone(&bodies);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let bodies_c = Arc::clone(&bodies_s);
            std::thread::spawn(move || {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 65536];
                let body_text = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert_ne!(read, 0);
                    received.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&received).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if received.len() >= end + 4 + length {
                            break text[end + 4..].to_owned();
                        }
                    }
                };
                if !body_text.contains("Return only a short title") {
                    bodies_c.lock().unwrap().push(serde_json::from_str(&body_text).unwrap());
                }
                let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                )
                .unwrap();
            });
        }
    });

    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap();

    // Legacy agent front matter with `thinking: false` must be accepted and ignored.
    call("agents.save", json!({"text": "---\nname: legacy\nthinking: false\n---\nLegacy agent.\n"})).unwrap();
    // Model entry omitting `thinking_enabled` takes DEFAULT_THINKING_ENABLED (true).
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "context_window": 100000, "max_output": 1000}],
        }]}),
    )
    .unwrap();
    let defaults = call("settings.get", json!({})).unwrap();
    assert_eq!(defaults["defaults"]["model_thinking_enabled"], true);

    let store = crate::agent::store::SessionStore::new(&dir.join("data"));
    let legacy_meta: crate::agent::store::SessionMeta = serde_json::from_value(json!({
        "title": "Old",
        "agent": "legacy",
        "model": "ds/flash",
        "thinking": false,
        "created_ms": 1,
    }))
    .unwrap();
    let sid = store.create(&legacy_meta).unwrap();

    call("chat.send", json!({"id": sid.as_str(), "text": "first"})).unwrap();
    wait_idle(&host);

    // Toggle the model's switch off and run the next turn.
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "thinking_enabled": false, "context_window": 100000, "max_output": 1000}],
        }]}),
    )
    .unwrap();
    call("chat.send", json!({"id": sid.as_str(), "text": "second"})).unwrap();
    wait_idle(&host);

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 2, "expected 2 requests, got {}", sent.len());
    assert_eq!(sent[0]["thinking"], json!({"type": "enabled"}));
    assert_eq!(sent[1]["thinking"], json!({"type": "disabled"}));

    drop(host);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn o7_session_status_and_mark_read() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = scratch();
    let fail_next = Arc::new(Mutex::new(false));
    let fail_s = Arc::clone(&fail_next);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());

    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let fail_c = Arc::clone(&fail_s);
            std::thread::spawn(move || {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 65536];
                let body_text = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert_ne!(read, 0);
                    received.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&received).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if received.len() >= end + 4 + length {
                            break text[end + 4..].to_owned();
                        }
                    }
                };
                if !body_text.contains("Return only a short title") && *fail_c.lock().unwrap() {
                    let body = r#"{"error":{"message":"bad request"}}"#;
                    write!(
                        stream,
                        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    return;
                }
                let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                )
                .unwrap();
            });
        }
    });

    let start_host = || {
        Agent::new(
            &dir.join("data"),
            &dir.join("module"),
            "0.1.0",
            Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
            Device::fixed,
            Device::turn,
            Arc::new(Sink::default()).events(),
        )
        .unwrap()
    };

    let host = start_host();
    let call = |h: &Arc<Agent>, op: &str, payload: Value| h.handle(op, &payload).unwrap();
    call(
        &host,
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "context_window": 100000, "max_output": 1000}],
        }]}),
    )
    .unwrap();

    // Legacy meta.json without `read_seq` lists as `idle`.
    let store = crate::agent::store::SessionStore::new(&dir.join("data"));
    let legacy_meta: crate::agent::store::SessionMeta = serde_json::from_value(json!({
        "title": "Legacy",
        "agent": "geek",
        "created_ms": 1,
    }))
    .unwrap();
    let legacy_id = store.create(&legacy_meta).unwrap();

    // New automation run ends Completed -> unread ("completed"), then mark_read clears to "idle".
    let auto_id = host.start_automation("geek", "run check").unwrap();
    wait_idle(&host);
    let list = call(&host, "sessions.list", json!({})).unwrap();
    let find_state = |list: &Value, sid: &str| -> String {
        list["sessions"].as_array().unwrap().iter().find(|s| s["id"] == sid).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(find_state(&list, legacy_id.as_str()), "idle");
    assert_eq!(find_state(&list, auto_id.as_str()), "completed");

    let snap = call(&host, "session.snapshot", json!({"id": auto_id.as_str()})).unwrap();
    let seq = snap["seq"].as_u64().unwrap();
    call(&host, "session.mark_read", json!({"id": auto_id.as_str(), "seq": seq})).unwrap();
    let after_read = call(&host, "sessions.list", json!({})).unwrap();
    assert_eq!(find_state(&after_read, auto_id.as_str()), "idle");

    // Failed turn on legacy session lights up "failed" and clears after mark_read & daemon restart.
    *fail_next.lock().unwrap() = true;
    call(&host, "chat.send", json!({"id": legacy_id.as_str(), "text": "trigger error"})).unwrap();
    wait_idle(&host);
    let after_fail = call(&host, "sessions.list", json!({})).unwrap();
    assert_eq!(find_state(&after_fail, legacy_id.as_str()), "failed");

    let fail_seq = call(&host, "session.snapshot", json!({"id": legacy_id.as_str()})).unwrap()["seq"].as_u64().unwrap();
    call(&host, "session.mark_read", json!({"id": legacy_id.as_str(), "seq": fail_seq})).unwrap();

    drop(host);
    let reopened = start_host();
    let persisted = call(&reopened, "sessions.list", json!({})).unwrap();
    assert_eq!(find_state(&persisted, auto_id.as_str()), "idle");
    assert_eq!(find_state(&persisted, legacy_id.as_str()), "idle");

    drop(reopened);
    let _ = std::fs::remove_dir_all(dir);
}

/// Messages a stopped turn did not take stay in the conversation as interjections and start
/// nothing; the next message takes them to the model (owner, 2026-12-14). A turn stopped while
/// it waited for a slot keeps them too.
#[test]
fn a_stop_keeps_the_messages_it_did_not_take_without_running_them() {
    use crate::agent::records::{RecordBody, TurnEndStatus, UserSource};
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&bodies);
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 65536];
                let body = loop {
                    let Ok(read) = stream.read(&mut buffer) else { return };
                    if read == 0 {
                        return;
                    }
                    received.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&received).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if received.len() >= end + 4 + length {
                            break text[end + 4..].to_owned();
                        }
                    }
                };
                if body.contains("Return only a short title") {
                    return;
                }
                let held = body.contains("hold-me") && !body.contains("next-message");
                seen.lock().unwrap().push(body);
                if held {
                    // Never answered: the turn is stopped while it waits for the model.
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                );
            });
        }
    });
    let dir = scratch();
    let host = Agent::new(
        &dir.join("data"),
        &dir.join("module"),
        "0.1.0",
        Backend::Fake(Arc::new(FakeTools { calls: Mutex::default() })),
        Device::fixed,
        Device::turn,
        Arc::new(Sink::default()).events(),
    )
    .unwrap();
    let call = |operation: &str, payload: Value| host.handle(operation, &payload).unwrap().unwrap();
    call(
        "providers.set",
        json!({"providers": [{
            "name": "ds", "protocol": "openai", "base_url": base_url, "api_key": "k",
            "models": [{"name": "flash", "vision": false, "thinking": "thinking_type", "context_window": 100000, "max_output": 1000}],
        }]}),
    );
    let bodies_of = |id: &str| -> Vec<(String, Option<UserSource>)> {
        let snapshot = call("session.snapshot", json!({"id": id}));
        snapshot["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| {
                let body: RecordBody = serde_json::from_value(record["body"].clone()).unwrap();
                match body {
                    RecordBody::User { text, source, .. } => (text, Some(source)),
                    RecordBody::TurnEnd { status, .. } => (format!("end {status:?}"), None),
                    other => (format!("{other:?}").chars().take(12).collect(), None),
                }
            })
            .collect()
    };

    // Stopped while the model works on the turn.
    let id = call("sessions.create", json!({"model": "ds/flash"}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": id, "text": "hold-me"}));
    let deadline = Instant::now() + Duration::from_secs(10);
    while bodies.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the turn never asked the model");
        std::thread::sleep(Duration::from_millis(10));
    }
    call("chat.send", json!({"id": id, "text": "also-this"}));
    call("chat.stop", json!({"id": id}));
    wait_idle(&host);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(bodies.lock().unwrap().len(), 1, "the stop started another turn");
    let records = bodies_of(&id);
    assert_eq!(records.last().unwrap(), &("also-this".to_owned(), Some(UserSource::Interjection)));
    assert!(records.contains(&(format!("end {:?}", TurnEndStatus::Stopped), None)));
    call("chat.send", json!({"id": id, "text": "next-message"}));
    wait_idle(&host);
    let last = bodies.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("also-this") && last.contains("next-message"), "{last}");

    // Stopped while it waits for a slot.
    let held = host.reactor.block_on(Arc::clone(&host.slots).acquire_many_owned(4)).unwrap();
    let queued = call("sessions.create", json!({"model": "ds/flash"}))["id"].as_str().unwrap().to_owned();
    call("chat.send", json!({"id": queued, "text": "queued"}));
    call("chat.send", json!({"id": queued, "text": "said-while-queued"}));
    call("chat.stop", json!({"id": queued}));
    wait_idle(&host);
    drop(held);
    let records = bodies_of(&queued);
    assert_eq!(records.last().unwrap(), &("said-while-queued".to_owned(), Some(UserSource::Interjection)));
    assert_eq!(bodies.lock().unwrap().len(), 2, "a queued turn that was stopped asked the model");
    drop(host);
    let _ = std::fs::remove_dir_all(dir);
}
