use super::*;
use crate::agent::backend::{Backend, TestBackend, ToolCallError};
use crate::agent::provider::{Completion, ProviderError, StopReason, ToolResult};
use crate::agent::state::AgentEvents;
use crate::agent::store::Transcript;
use crate::tools::error::PublicError;
use crate::tools::schema as tool_schema;
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    sync::{Mutex, atomic::AtomicUsize},
};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/invalid-arguments.json");

fn invalid_inputs() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("android", "clipboard", json!({"operation": "write", "text": false})),
        ("android", "intent", json!({"operation": "view", "package_name": "example.app"})),
        ("android", "launch", json!({"operation": "component", "package_name": "example.app"})),
        (
            "android",
            "notification",
            json!({"operation": "invoke_action", "notification_ref": "test", "action_index": 256}),
        ),
        ("android", "package", json!({"operation": "all"})),
        ("automation", "delete", json!({"automation_id": "invalid", "expected_revision": 1})),
        ("automation", "get", json!({"history_limit": 10})),
        ("automation", "list", json!({"limit": -1})),
        ("automation", "run", json!({"automation_id": false})),
        ("automation", "save", json!({"name": "Example", "enabled": true, "trigger": {"type": "missing"}})),
        (
            "automation",
            "set_enabled",
            json!({"automation_id": "00000000-0000-4000-8000-000000000001", "expected_revision": 1, "enabled": []}),
        ),
        ("command", "run", json!({"timeout_ms": "25"})),
        ("filesystem", "download", json!({"destination": "/test/file"})),
        ("filesystem", "inspect", json!({"target": "/test/file", "unexpected": true})),
        ("filesystem", "manage", json!({"operation": "move", "target": "/test/file"})),
        ("filesystem", "read", json!({"target": "/test/file", "encoding": "invalid"})),
        ("filesystem", "write", json!({"mode": "edit", "target": "/test/file", "content": "example"})),
        ("network", "capture", json!({"operation": "read", "capture_id": "invalid"})),
        ("network", "diagnose", json!({"test": "tcp", "host": "example.invalid", "port": 65536})),
        ("network", "inspect", json!({"scope": "invalid"})),
        ("network", "packet", json!({"operation": "decode", "source": {"index": 2}})),
        ("task_control", "cancel", json!({"task_id": []})),
        ("task_control", "get", json!({"task_id": "invalid"})),
        ("task_control", "list", json!({"states": ["invalid"]})),
        (
            "visual",
            "interact",
            json!({"operation": "tap", "observation_id": "00000000-0000-4000-8000-000000000001", "x": -1, "y": 1}),
        ),
        ("visual", "observe", json!({"include_image": "maybe"})),
        ("visual", "return_to_chat", json!({"unexpected": true})),
        ("visual", "view", json!({"source": {"path": false}})),
        ("ask_user", "ask", json!({"options": ["Yes", "No"]})),
        ("fetch", "get", json!({"url": false})),
        ("session", "compact", json!({"id": "invalid"})),
        ("session", "create", json!({"prompt": []})),
        ("session", "delete", json!({"id": "invalid"})),
        ("session", "list", json!({"unexpected": true})),
        ("session", "read", json!({"wait_ms": -1})),
        ("session", "rename", json!({"title": "Example"})),
        ("session", "stop", json!({"id": false})),
        ("skill", "load", json!({"file": "notes.md"})),
        ("web_search", "query", json!({"query": []})),
    ]
}

fn malformed_calls() -> Vec<ToolCall> {
    let cases = invalid_inputs();
    let runtime: BTreeSet<_> = tool_schema::model_tools()
        .iter()
        .filter_map(|spec| tool_schema::backend_tool(&spec.name).map(|schema| (spec.name.as_str(), schema)))
        .flat_map(|(tool, schema)| tool_schema::actions(schema).map(move |action| (tool, action)))
        .collect();
    assert_eq!(runtime.len(), 28);
    let own_tools: Vec<_> = tool_schema::model_tools()
        .iter()
        .filter_map(|spec| tool_schema::agent_tool(&spec.name).map(|schema| (&spec.name, schema)))
        .collect();
    assert_eq!(own_tools.len(), 5);
    let mut expected: BTreeSet<_> =
        runtime.iter().map(|(tool, action)| (tool.to_string(), action.to_string())).collect();
    for (tool, schema) in own_tools {
        for action in tool_schema::actions(schema) {
            expected.insert((tool.clone(), action.to_owned()));
        }
    }
    let covered: BTreeSet<_> = cases.iter().map(|(tool, action, _)| (tool.to_string(), action.to_string())).collect();
    assert_eq!(covered, expected);
    assert_eq!(covered.len(), cases.len());

    cases
        .into_iter()
        .flat_map(|(tool, action, input)| {
            let mut flat = input.clone();
            assert!(flat.as_object_mut().unwrap().insert("action".into(), json!(action)).is_none());
            [
                ("object", json!({"action": action, "input": input})),
                ("flat", flat),
                ("string", json!({"action": action, "input": input.to_string()})),
                ("boolean", json!({"action": action, "input": false})),
            ]
            .map(|(form, arguments)| ToolCall {
                id: format!("{tool}.{action}/{form}"),
                name: tool.into(),
                arguments,
            })
        })
        .chain([ToolCall {
            id: "visual.observe/raw_string".into(),
            name: "visual".into(),
            arguments: json!({"action": "observe", "input": "not an object"}),
        }])
        .collect()
}

/// The same decoder the daemon uses before dispatch, with no Android operations behind it.
#[derive(Default)]
struct ValidationPort {
    submitted: AtomicUsize,
    decoded: AtomicUsize,
}

impl TestBackend for ValidationPort {
    fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError> {
        self.submitted.fetch_add(1, Ordering::Relaxed);
        let error = tool_schema::decode_tool_call(tool, action, input)
            .expect_err("an invalid argument case passed the decoder");
        self.decoded.fetch_add(1, Ordering::Relaxed);
        Err(ToolCallError::Tool(error))
    }

    fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), ToolError> {
        unreachable!("invalid arguments cannot produce an image")
    }
}

struct NoEvents;

impl Events for NoEvents {
    fn delta(&self, _: &StreamEvent<'_>) {}
    fn record(&self, _: &TranscriptRecord) {}
}

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("transcript.jsonl"));
        let _ = fs::remove_dir(&self.0);
    }
}

/// Gives one reply per batch of calls, then ends the turn; keeps every result it is sent.
struct ModelProbe {
    batches: Mutex<std::collections::VecDeque<Vec<ToolCall>>>,
    results: Mutex<Vec<ToolResult>>,
}

impl Model for ModelProbe {
    fn complete<'a>(
        &'a self,
        request: ChatRequest<'a>,
        _: &'a mut (dyn FnMut(StreamEvent<'_>) + Send),
    ) -> BoxFuture<'a, Result<Completion, ProviderError>> {
        Box::pin(async move {
            if let Some(Message::ToolResults(results)) = request.messages.last() {
                self.results.lock().unwrap().extend(results.iter().cloned());
            }
            if let Some(calls) = self.batches.lock().unwrap().pop_front() {
                return Ok(Completion { tool_calls: calls, stop: Some(StopReason::ToolUse), ..Completion::default() });
            }
            Ok(Completion { text: "Done.".into(), stop: Some(StopReason::EndTurn), ..Completion::default() })
        })
    }
}

/// Each call in a reply of its own, so no call's failure changes another's.
fn model_errors(calls: &[ToolCall], port: &Arc<ValidationPort>) -> Vec<String> {
    let results = model_results(calls.iter().map(|call| vec![call.clone()]).collect(), port.clone());
    assert_eq!(port.submitted.load(Ordering::Relaxed), port.decoded.load(Ordering::Relaxed));
    calls
        .iter()
        .zip(results)
        .map(|(call, result)| {
            assert_eq!(result.call_id, call.id);
            assert!(result.is_error, "unexpected success for {}", call.id);
            let [Part::Text(error)] = result.content.as_slice() else {
                panic!("expected only error text for {}", call.id);
            };
            assert!(
                !error.contains("is not one of this agent's tools") || call.name == "context",
                "the fixture must use model-facing tools: {}",
                call.id
            );
            error.clone()
        })
        .collect()
}

/// Runs one turn whose model replies with `batches` in turn, and returns every tool result.
fn model_results(batches: Vec<Vec<ToolCall>>, backend: Arc<dyn TestBackend>) -> Vec<ToolResult> {
    let expected = batches.iter().map(Vec::len).sum::<usize>();
    let id = UuidV4::parse(uuid::Uuid::new_v4().to_string()).unwrap();
    let path = std::env::temp_dir().join(format!("harnessgeek-invalid-arguments-{id}"));
    fs::create_dir(&path).unwrap();
    let dir = TestDir(path);
    let mut transcript = Transcript::open(&dir.0.join("transcript.jsonl")).unwrap();
    transcript.append(1, None, user_record("Check tool arguments.".into(), UserSource::User)).unwrap();
    let transcript = Mutex::new(transcript);
    let host = Agent::new(
        &dir.0,
        &dir.0,
        "test",
        Backend::Fake(backend.clone()),
        || unreachable!(),
        || unreachable!(),
        AgentEvents {
            emit: Box::new(|_, _, _, _| {}),
            notify: Box::new(|_| {}),
            activity_changed: Box::new(|| {}),
            screen_overlay: Box::new(|_| {}),
        },
    )
    .unwrap();
    let model = ModelProbe { batches: Mutex::new(batches.into()), results: Mutex::default() };
    let control = Control::default();
    let session = Session {
        id: id.as_str(),
        transcript: &transcript,
        resolve: &|_| unreachable!(),
        events: &NoEvents,
        control: &control,
    };
    let setup = TurnSetup {
        system: String::new(),
        tools: tool_specs().unwrap(),
        thinking: false,
        tail: String::new(),
        model_ref: "test/test".into(),
        can_ask: true,
        thresholds: compact::Thresholds::new(&Settings::default(), 1_000_000),
    };
    let tools = TurnTools {
        host: &host,
        id: &id,
        control: &control,
        source: UserSource::User,
        skills: Vec::new(),
        runtime: BackendTools {
            backend: Backend::Fake(backend),
            blobs: dir.0.clone(),
            foreground_wait: Duration::ZERO,
            workspace: None,
        },
        screen: tokio::sync::Mutex::new(None),
        overlay_active: std::sync::atomic::AtomicBool::new(false),
    };
    let outcome = host.reactor.block_on(runner::run_turn(&session, &setup, &model, &model, &tools));
    assert_eq!(outcome.unwrap(), TurnOutcome::Completed);
    let results = model.results.into_inner().unwrap();
    assert_eq!(results.len(), expected);
    results
}

fn invalid_arguments() -> String {
    let calls = malformed_calls();
    let port = Arc::new(ValidationPort::default());
    let errors = model_errors(&calls, &port);
    assert_eq!(port.decoded.load(Ordering::Relaxed), 28 * 3);
    let rows: Vec<_> = calls
        .iter()
        .zip(errors)
        .map(|(call, error)| {
            json!({
                "case": call.id,
                "tool": call.name,
                "arguments": call.arguments,
                "error": error,
            })
        })
        .collect();
    serde_json::to_string_pretty(&rows).unwrap() + "\n"
}

#[test]
fn invalid_argument_messages_match_the_fixture() {
    let actual = invalid_arguments();
    let expected = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/invalid-arguments.json"));
    if actual != expected {
        let offset = actual.bytes().zip(expected.bytes()).take_while(|(a, b)| a == b).count();
        let line = actual.bytes().take(offset).filter(|&byte| byte == b'\n').count() + 1;
        panic!(
            "invalid-arguments.json differs at line {line}, byte {offset}\nexpected: {:?}\nactual: {:?}",
            expected.lines().nth(line - 1),
            actual.lines().nth(line - 1),
        );
    }
}

#[test]
#[ignore = "rewrites the model-facing error fixture"]
fn write_invalid_arguments() {
    fs::write(FIXTURE, invalid_arguments()).unwrap();
}

#[test]
fn context_calls_are_rejected_without_reaching_the_daemon() {
    let calls = ["status", "catalog"].map(|action| ToolCall {
        id: format!("context.{action}"),
        name: "context".into(),
        arguments: json!({"action": action, "input": {}}),
    });
    let port = Arc::new(ValidationPort::default());
    let errors = model_errors(&calls, &port);
    assert_eq!(errors, ["context is not one of this agent's tools"; 2]);
    assert_eq!(port.submitted.load(Ordering::Relaxed), 0);
}

/// A screen whose input always fails, counting what reaches it.
#[derive(Default)]
struct RefusingScreen {
    reached: AtomicUsize,
}

impl TestBackend for RefusingScreen {
    fn call(&self, tool: &str, action: &str, _: Value) -> Result<Value, ToolCallError> {
        assert_eq!((tool, action), ("visual", "interact"));
        self.reached.fetch_add(1, Ordering::Relaxed);
        Err(ToolCallError::Tool(PublicError::new(ErrorCode::StaleReference, "visual target changed")))
    }

    fn read_image(&self, _: &str) -> Result<(Vec<u8>, String), ToolError> {
        unreachable!("taps produce no image")
    }
}

#[test]
fn a_failed_screen_action_stops_the_rest_of_its_reply() {
    let tap = |id: &str, node: u32| ToolCall {
        id: id.into(),
        name: "visual".into(),
        arguments: json!({"action": "interact", "input": {
            "operation": "tap", "observation_id": "00000000-0000-4000-8000-000000000001", "node": node,
        }}),
    };
    let screen = Arc::new(RefusingScreen::default());
    let results = model_results(vec![vec![tap("1", 3), tap("2", 4)], vec![tap("3", 5)]], screen.clone());
    // The second tap of the first reply never reaches the screen; the next reply starts afresh.
    assert_eq!(screen.reached.load(Ordering::Relaxed), 2);
    let text = |result: &ToolResult| match result.content.as_slice() {
        [Part::Text(text)] => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    assert!(results.iter().all(|result| result.is_error));
    assert!(text(&results[0]).contains("STALE_REFERENCE"), "{}", text(&results[0]));
    assert!(text(&results[1]).starts_with("not run: an earlier screen action in this reply failed"));
    assert!(text(&results[2]).contains("STALE_REFERENCE"), "{}", text(&results[2]));
}
