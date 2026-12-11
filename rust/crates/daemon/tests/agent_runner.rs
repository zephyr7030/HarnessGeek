use daemon::agent::provider::{
    ChatRequest, Completion, Failure, Message, Part, ProviderError, StopReason, StreamEvent,
    ToolCall,
};
use daemon::agent::runner::{
    BoxFuture, Control, Events, Model, Session, SessionState, ToolOutput, Tools, TurnOutcome,
    TurnSetup, answer_record, recover, run_turn, session_state, user_record,
};
use daemon::agent::store::Transcript;
use daemon::agent::records::{RecordBody, ToolOutcome, TranscriptRecord, TurnEndStatus, UserSource};
use serde_json::json;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Scripted {
    replies: Mutex<VecDeque<Result<Completion, ProviderError>>>,
    requests: Mutex<Vec<Vec<Message>>>,
    /// Waits this long before answering, so a test can stop or interject meanwhile.
    delay: Duration,
}

impl Scripted {
    fn new(replies: Vec<Result<Completion, ProviderError>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::default(),
            delay: Duration::ZERO,
        }
    }
}

impl Model for Scripted {
    fn complete<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_event: &'a mut (dyn FnMut(StreamEvent<'_>) + Send),
    ) -> BoxFuture<'a, Result<Completion, ProviderError>> {
        self.requests
            .lock()
            .unwrap()
            .push(request.messages.to_vec());
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("a scripted reply");
        Box::pin(async move {
            let text = match &reply {
                Ok(completion) => completion.text.clone(),
                Err(error) => error.partial.text.clone(),
            };
            if !text.is_empty() {
                on_event(StreamEvent::Text(&text));
            }
            tokio::time::sleep(self.delay).await;
            reply
        })
    }
}

struct FakeTools {
    delay: Duration,
    calls: Mutex<Vec<String>>,
}

impl Tools for FakeTools {
    fn call<'a>(&'a self, call: &'a ToolCall, control: &'a Control) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(call.name.clone());
            tokio::select! {
                () = tokio::time::sleep(self.delay) => {}
                () = control.wait_stop() => return daemon::agent::runner::cancelled_output(),
            }
            ToolOutput {
                outcome: ToolOutcome::Ok,
                output: json!(format!("{} ran", call.name)),
                images: vec![],
                diffs: vec![],
            }
        })
    }
}

#[derive(Default)]
struct Recorded {
    kinds: Mutex<Vec<String>>,
    deltas: Mutex<usize>,
}

impl Events for Recorded {
    fn delta(&self, _: &StreamEvent<'_>) {
        *self.deltas.lock().unwrap() += 1;
    }
    fn record(&self, record: &TranscriptRecord) {
        let kind = serde_json::to_value(&record.body).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_owned();
        self.kinds.lock().unwrap().push(kind);
    }
}

fn reply(text: &str, calls: &[(&str, &str)]) -> Result<Completion, ProviderError> {
    Ok(Completion {
        text: text.into(),
        tool_calls: calls
            .iter()
            .map(|(id, name)| ToolCall {
                id: (*id).into(),
                name: (*name).into(),
                arguments: if *name == "ask_user" {
                    json!({"action": "ask", "input": {"question": "Which?"}})
                } else {
                    json!({})
                },
            })
            .collect(),
        stop: Some(if calls.is_empty() {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        }),
        ..Completion::default()
    })
}

fn failure(kind: Failure, partial: &str) -> Result<Completion, ProviderError> {
    Err(ProviderError::new(
        kind,
        "boom",
        Completion {
            text: partial.into(),
            ..Completion::default()
        },
    ))
}

fn waiting(kind: Failure, retry_after: Duration) -> Result<Completion, ProviderError> {
    failure(kind, "").map_err(|mut error| {
        error.retry_after = Some(retry_after);
        error
    })
}

struct Fixture {
    dir: PathBuf,
    transcript: Mutex<Transcript>,
    events: Recorded,
    control: Control,
}

impl Fixture {
    fn new(prompt: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "harnessgeek-runner-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut transcript = Transcript::open(&dir.join("transcript.jsonl")).unwrap();
        transcript
            .append(0, None, user_record(prompt.into(), UserSource::User))
            .unwrap();
        Self {
            dir,
            transcript: Mutex::new(transcript),
            events: Recorded::default(),
            control: Control::default(),
        }
    }

    fn session(&self) -> Session<'_> {
        Session {
            id: "session-1",
            transcript: &self.transcript,
            resolve: &|name| Part::Text(format!("[{name}]")),
            events: &self.events,
            control: &self.control,
        }
    }

    fn kinds(&self) -> Vec<String> {
        self.transcript
            .lock()
            .unwrap()
            .records()
            .iter()
            .map(|record| {
                serde_json::to_value(&record.body).unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn last(&self) -> RecordBody {
        self.transcript
            .lock()
            .unwrap()
            .records()
            .last()
            .unwrap()
            .body
            .clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(can_ask: bool) -> TurnSetup {
    TurnSetup {
        system: "sys".into(),
        tools: daemon::agent::tools::tool_specs().unwrap(),
        thinking: false,
        tail: "[env]".into(),
        model_ref: "p/m".into(),
        can_ask,
        thresholds: daemon::agent::compact::Thresholds::new(
            &daemon::agent::settings::Settings::default(),
            1_000_000,
        ),
    }
}

fn tools(delay: Duration) -> FakeTools {
    FakeTools {
        delay,
        calls: Mutex::default(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_tool_turn_runs_to_its_answer() {
    let fixture = Fixture::new("fix it");
    let model = Scripted::new(vec![
        reply("looking", &[("c1", "command")]),
        reply("done", &[]),
    ]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        fixture.kinds(),
        [
            "user",
            "assistant",
            "tool_call",
            "tool_result",
            "assistant",
            "turn_end"
        ]
    );
    assert_eq!(*fixture.events.kinds.lock().unwrap(), fixture.kinds()[1..]);
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[0],
        [Message::User(vec![
            Part::Text("fix it".into()),
            Part::Text("[env]".into())
        ])]
    );
    let Message::ToolResults(results) = &requests[1][2] else {
        panic!()
    };
    assert_eq!(results[0].content, [Part::Text("command ran".into())]);
    let records = fixture.transcript.lock().unwrap();
    assert_eq!(records.records()[1].model.as_deref(), Some("p/m"));
    assert_eq!(session_state(records.records()), SessionState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_tool_the_agent_lacks_is_refused_not_run() {
    let fixture = Fixture::new("fix it");
    let model = Scripted::new(vec![
        reply("", &[("c1", "command"), ("a1", "ask_user")]),
        reply("done", &[]),
    ]);
    let tools = tools(Duration::ZERO);
    let mut only_files = setup(true);
    only_files.tools.retain(|spec| spec.name == "filesystem");
    let outcome = run_turn(&fixture.session(), &only_files, &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    assert!(tools.calls.lock().unwrap().is_empty());
    let records = fixture.transcript.lock().unwrap();
    let refused = records
        .records()
        .iter()
        .filter(|record| {
            matches!(
                &record.body,
                RecordBody::ToolResult { outcome: ToolOutcome::Error, output, .. }
                    if output.as_str().is_some_and(|text| text.contains("not one of this agent's tools"))
            )
        })
        .count();
    assert_eq!(refused, 2);
}

#[tokio::test(start_paused = true)]
async fn a_question_cut_off_at_the_output_limit_is_not_asked() {
    let fixture = Fixture::new("ask me");
    // The reply ran out of output tokens inside the call: its JSON never closed.
    let cut = Ok(Completion {
        tool_calls: vec![ToolCall {
            id: "q1".into(),
            name: "ask_user".into(),
            arguments: json!("{\"action\": \"ask\", \"input\": {\"question\": \"选项:逗号。选项:"),
        }],
        stop: Some(StopReason::MaxTokens),
        ..Completion::default()
    });
    let model = Scripted::new(vec![cut, reply("asked properly next time", &[])]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let transcript = fixture.transcript.lock().unwrap();
    assert!(transcript.records().iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolResult { call_id, outcome: ToolOutcome::Error, output, .. }
            if call_id == "q1" && output.as_str().is_some_and(|text| text.contains("cut off"))
    )));
}

#[tokio::test(start_paused = true)]
async fn a_question_without_a_question_is_not_asked() {
    let fixture = Fixture::new("ask me");
    let empty = Ok(Completion {
        tool_calls: vec![ToolCall {
            id: "q1".into(),
            name: "ask_user".into(),
            arguments: json!({"action": "ask", "input": {"options": ["Red", "Blue"]}}),
        }],
        stop: Some(StopReason::ToolUse),
        ..Completion::default()
    });
    let model = Scripted::new(vec![empty, reply("asked properly next time", &[])]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let transcript = fixture.transcript.lock().unwrap();
    assert!(transcript.records().iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolResult { call_id, outcome: ToolOutcome::Error, output, .. }
            if call_id == "q1" && output.as_str().is_some_and(|text| text.contains("non-empty question"))
    )));
}

#[tokio::test(start_paused = true)]
async fn a_question_in_a_lenient_shape_is_recorded_in_the_contracts_shape() {
    let fixture = Fixture::new("ask me");
    // DeepSeek writes the input at the top level and the options as a string.
    let lenient = Ok(Completion {
        tool_calls: vec![ToolCall {
            id: "q1".into(),
            name: "ask_user".into(),
            arguments: json!({"question": "Which?", "options": "[\"Red\", \"Blue\"]"}),
        }],
        stop: Some(StopReason::ToolUse),
        ..Completion::default()
    });
    let model = Scripted::new(vec![lenient]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        TurnOutcome::Waiting {
            call_id: "q1".into()
        }
    );
    let transcript = fixture.transcript.lock().unwrap();
    assert!(transcript.records().iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolCall { call_id, arguments, .. }
            if call_id == "q1"
                && *arguments == json!({"action": "ask", "input": {"question": "Which?", "options": ["Red", "Blue"]}})
    )));
}

#[test]
fn a_recorded_question_with_cut_off_arguments_is_recovered_not_awaited() {
    let mut fixture_records = vec![
        TranscriptRecord {
            seq: 1,
            at_ms: 0,
            model: None,
            body: RecordBody::User {
                text: "ask me".into(),
                attachments: vec![],
                source: UserSource::User,
                answers_call: None,
                config: None,
            },
        },
        TranscriptRecord {
            seq: 2,
            at_ms: 0,
            model: None,
            body: RecordBody::ToolCall {
                call_id: "q1".into(),
                tool: "ask_user".into(),
                arguments: json!("{\"input\": {\"question\": \"选项:"),
            },
        },
    ];
    // A complete question without a question asked nothing either.
    let mut no_question = fixture_records.clone();
    no_question[1].body = RecordBody::ToolCall {
        call_id: "q1".into(),
        tool: "ask_user".into(),
        arguments: json!({"action": "ask", "input": {"options": ["Red"]}}),
    };
    assert_eq!(
        session_state(&no_question),
        SessionState::Interrupted {
            open_calls: vec!["q1".into()]
        }
    );
    assert_eq!(
        session_state(&fixture_records),
        SessionState::Interrupted {
            open_calls: vec!["q1".into()]
        }
    );
    fixture_records.truncate(1);
    assert_eq!(
        session_state(&fixture_records),
        SessionState::Interrupted { open_calls: vec![] }
    );
}

#[tokio::test(start_paused = true)]
async fn only_the_first_question_of_a_reply_waits() {
    let fixture = Fixture::new("plan it");
    let model = Scripted::new(vec![reply("", &[("q1", "ask_user"), ("q2", "ask_user")])]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        TurnOutcome::Waiting {
            call_id: "q1".into()
        }
    );
    let mut transcript = fixture.transcript.lock().unwrap();
    assert!(transcript.records().iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolResult { call_id, outcome: ToolOutcome::Error, .. } if call_id == "q2"
    )));
    assert_eq!(
        session_state(transcript.records()),
        SessionState::Waiting {
            call_id: "q1".into()
        }
    );
    // The one answer the App sends pairs with the question that waits.
    let answer = answer_record(transcript.records(), "yes".into()).unwrap();
    transcript.append(0, None, answer).unwrap();
    // Every call has its result, so the next request can be made.
    let resolve = |name: &str| Part::Text(name.to_owned());
    assert!(daemon::agent::context::messages(transcript.records(), &resolve, 0).is_ok());
}

#[tokio::test(start_paused = true)]
async fn retried_attempts_leave_no_partial_output_and_honour_retry_after() {
    let fixture = Fixture::new("hi");
    let model = Scripted::new(vec![
        failure(Failure::Overloaded, "par"),
        waiting(Failure::RateLimit, Duration::from_secs(30)),
        reply("whole", &[]),
    ]);
    let started = tokio::time::Instant::now();
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    // About two seconds, shortened by jitter, then the thirty the service asked for.
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(31_600) && elapsed <= Duration::from_secs(32));
    assert_eq!(fixture.kinds(), ["user", "assistant", "turn_end"]);
    assert_eq!(model.requests.lock().unwrap()[2].len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_last_failure_keeps_its_partial_output_and_names_its_cause() {
    let fixture = Fixture::new("hi");
    let model = Scripted::new(vec![failure(Failure::Auth, "par")]);
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Failed("boom".into()));
    assert_eq!(fixture.kinds(), ["user", "assistant", "turn_end"]);
    assert_eq!(
        fixture.last(),
        RecordBody::TurnEnd {
            status: TurnEndStatus::Failed,
            error: Some("boom".into()),
            cause: Some("auth".into()),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn retries_run_out_after_ten_and_timeouts_after_three() {
    for (kind, requests) in [(Failure::Overloaded, 11), (Failure::Timeout, 4)] {
        let fixture = Fixture::new("hi");
        let model = Scripted::new((0..requests).map(|_| failure(kind, "")).collect());
        let outcome = run_turn(
            &fixture.session(),
            &setup(true),
            &model,
            &model,
            &tools(Duration::ZERO),
        )
        .await
        .unwrap();
        assert_eq!(outcome, TurnOutcome::Failed("boom".into()));
        assert_eq!(model.requests.lock().unwrap().len(), requests);
    }
}

#[tokio::test(start_paused = true)]
async fn without_network_the_request_waits_on_its_own_budget() {
    let fixture = Fixture::new("hi");
    let mut replies: Vec<_> = (0..20).map(|_| failure(Failure::Unreachable, "")).collect();
    replies.push(reply("back", &[]));
    let model = Scripted::new(replies);
    let started = tokio::time::Instant::now();
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    // 2 + 4 + 8 + 16, then thirty seconds apart: far more than the ten ordinary retries.
    assert_eq!(started.elapsed(), Duration::from_secs(30 + 16 * 30));
}

#[tokio::test(start_paused = true)]
async fn a_context_overflow_is_summarized_and_tried_once_more() {
    let fixture = Fixture::new("hi");
    let model = Scripted::new(vec![
        failure(Failure::ContextOverflow, ""),
        reply("fits", &[]),
    ]);
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let fixture = Fixture::new("hi");
    let model = Scripted::new(vec![
        failure(Failure::ContextOverflow, ""),
        failure(Failure::ContextOverflow, ""),
    ]);
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Failed("boom".into()));
    assert!(matches!(
        fixture.last(),
        RecordBody::TurnEnd { cause: Some(cause), .. } if cause == "context_overflow"
    ));
}

#[tokio::test(start_paused = true)]
async fn a_reply_cut_by_the_output_limit_is_continued() {
    let fixture = Fixture::new("write a lot");
    let cut = Ok(Completion {
        text: "first half".into(),
        stop: Some(StopReason::MaxTokens),
        ..Completion::default()
    });
    let model = Scripted::new(vec![cut, reply("second half", &[])]);
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        fixture.kinds(),
        ["user", "assistant", "user", "assistant", "turn_end"]
    );
    let requests = model.requests.lock().unwrap();
    let Some(Message::User(parts)) = requests[1].last() else {
        panic!("the continuation is the newest message");
    };
    assert!(matches!(&parts[0], Part::Text(text) if text.contains("output token limit")));
}

#[tokio::test(start_paused = true)]
async fn ask_user_waits_and_the_answer_resumes_the_turn() {
    let fixture = Fixture::new("clean up?");
    let model = Scripted::new(vec![
        reply("", &[("a", "ask_user"), ("b", "command")]),
        reply("cleaned", &[]),
    ]);
    let tools = tools(Duration::ZERO);
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        TurnOutcome::Waiting {
            call_id: "a".into()
        }
    );
    assert_eq!(*tools.calls.lock().unwrap(), ["command"]);
    {
        let mut transcript = fixture.transcript.lock().unwrap();
        assert_eq!(
            session_state(transcript.records()),
            SessionState::Waiting {
                call_id: "a".into()
            }
        );
        // A daemon restart while waiting keeps waiting.
        assert_eq!(
            recover(&mut transcript).unwrap(),
            SessionState::Waiting {
                call_id: "a".into()
            }
        );
        let answer = answer_record(transcript.records(), "yes".into()).unwrap();
        transcript.append(1, None, answer).unwrap();
    }
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let requests = model.requests.lock().unwrap();
    let Message::ToolResults(results) = &requests[1][2] else {
        panic!("{:?}", requests[1])
    };
    assert_eq!(
        results
            .iter()
            .map(|result| result.call_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(results[0].content, [Part::Text("yes".into())]);
}

#[tokio::test(start_paused = true)]
async fn automation_runs_cannot_ask() {
    let fixture = Fixture::new("nightly");
    let model = Scripted::new(vec![reply("", &[("a", "ask_user")]), reply("stopped", &[])]);
    let outcome = run_turn(
        &fixture.session(),
        &setup(false),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let records = fixture.transcript.lock().unwrap();
    assert!(matches!(
        &records.records()[3].body,
        RecordBody::ToolResult {
            outcome: ToolOutcome::Error,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_the_running_tool_and_ends_the_turn() {
    let fixture = Arc::new(Fixture::new("long"));
    let model = Scripted::new(vec![reply("", &[("c", "command"), ("d", "command")])]);
    let tools = tools(Duration::from_secs(600));
    let stopper = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            fixture.control.stop();
        })
    };
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    stopper.await.unwrap();
    assert_eq!(outcome, TurnOutcome::Stopped);
    assert_eq!(
        fixture.kinds(),
        [
            "user",
            "assistant",
            "tool_call",
            "tool_call",
            "tool_result",
            "tool_result",
            "turn_end"
        ]
    );
    assert_eq!(*tools.calls.lock().unwrap(), ["command"]);
    assert_eq!(
        fixture.last(),
        RecordBody::TurnEnd {
            status: TurnEndStatus::Stopped,
            error: None,
            cause: None,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn stop_during_streaming_records_the_partial_reply() {
    let fixture = Arc::new(Fixture::new("talk"));
    let mut model = Scripted::new(vec![reply("partial words", &[])]);
    model.delay = Duration::from_secs(60);
    let stopper = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture.control.stop();
        })
    };
    let outcome = run_turn(
        &fixture.session(),
        &setup(true),
        &model,
        &model,
        &tools(Duration::ZERO),
    )
    .await
    .unwrap();
    stopper.await.unwrap();
    assert_eq!(outcome, TurnOutcome::Stopped);
    let records = fixture.transcript.lock().unwrap();
    assert!(matches!(
        &records.records()[1].body,
        RecordBody::Assistant { complete: false, text, .. } if text == "partial words"
    ));
}

#[tokio::test(start_paused = true)]
async fn an_interjection_joins_before_the_next_request() {
    let fixture = Arc::new(Fixture::new("go"));
    let model = Scripted::new(vec![reply("", &[("c", "command")]), reply("ok", &[])]);
    let tools = tools(Duration::from_secs(10));
    let interjector = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture.control.interject("also X".into(), Vec::new());
        })
    };
    run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    interjector.await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[1].last().unwrap(),
        &Message::User(vec![
            Part::Text("also X".into()),
            Part::Text("[env]".into())
        ])
    );
    let records = fixture.transcript.lock().unwrap();
    assert!(matches!(
        &records.records()[4].body,
        RecordBody::User {
            source: UserSource::Interjection,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn an_interjection_with_attachments_joins_before_the_next_request() {
    let fixture = Arc::new(Fixture::new("go"));
    let model = Scripted::new(vec![reply("", &[("c", "command")]), reply("ok", &[])]);
    let tools = tools(Duration::from_secs(10));
    let interjector = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture
                .control
                .interject("see image".into(), vec!["photo.png".into()]);
        })
    };
    run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    interjector.await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[1].last().unwrap(),
        &Message::User(vec![
            Part::Text("[photo.png]".into()),
            Part::Text("see image".into()),
            Part::Text("[env]".into()),
        ])
    );
    let records = fixture.transcript.lock().unwrap();
    assert!(matches!(
        &records.records()[4].body,
        RecordBody::User {
            text,
            attachments,
            source: UserSource::Interjection,
            ..
        } if text == "see image" && attachments == &vec!["photo.png".to_owned()]
    ));
}

#[test]
fn recovery_cancels_open_calls_and_ends_the_turn_interrupted() {
    let fixture = Fixture::new("x");
    let mut transcript = fixture.transcript.lock().unwrap();
    for body in [
        RecordBody::Assistant {
            thinking: vec![],
            text: String::new(),
            complete: true,
            thinking_ms: None,
            usage: None,
        },
        RecordBody::ToolCall {
            call_id: "c".into(),
            tool: "command".into(),
            arguments: json!({}),
        },
        RecordBody::ToolCall {
            call_id: "q".into(),
            tool: "ask_user".into(),
            arguments: json!({"action": "ask", "input": {"question": "Which?"}}),
        },
    ] {
        transcript.append(1, None, body).unwrap();
    }
    // A crash mid-batch: the command is cancelled, the question still waits.
    assert_eq!(
        recover(&mut transcript).unwrap(),
        SessionState::Waiting {
            call_id: "q".into()
        }
    );
    assert!(matches!(
        &transcript.records().last().unwrap().body,
        RecordBody::ToolResult { outcome: ToolOutcome::Cancelled, call_id, .. } if call_id == "c"
    ));
    drop(transcript);

    let fixture = Fixture::new("y");
    let mut transcript = fixture.transcript.lock().unwrap();
    assert_eq!(recover(&mut transcript).unwrap(), SessionState::Idle);
    assert_eq!(
        transcript.records().last().unwrap().body,
        RecordBody::TurnEnd {
            status: TurnEndStatus::Interrupted,
            error: None,
            cause: None,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn an_answer_given_while_the_batch_runs_continues_the_turn() {
    let fixture = Arc::new(Fixture::new("check then ask"));
    let model = Scripted::new(vec![
        reply("", &[("q", "ask_user"), ("c", "command")]),
        reply("thanks", &[]),
    ]);
    let tools = tools(Duration::from_secs(10));
    let answerer = {
        let fixture = Arc::clone(&fixture);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture.control.answer("go ahead".into());
        })
    };
    let outcome = run_turn(&fixture.session(), &setup(true), &model, &model, &tools)
        .await
        .unwrap();
    answerer.await.unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        fixture.kinds(),
        [
            "user",
            "assistant",
            "tool_call",
            "tool_call",
            "tool_result",
            "user",
            "assistant",
            "turn_end"
        ]
    );
    let requests = model.requests.lock().unwrap();
    let Message::ToolResults(results) = &requests[1][2] else {
        panic!("{:?}", requests[1])
    };
    assert_eq!(results[0].call_id, "q");
    assert_eq!(results[0].content, [Part::Text("go ahead".into())]);
}
