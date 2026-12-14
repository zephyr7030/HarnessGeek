//! Automations: dues, manual runs, events, cancellation, deletion and restarts, as 0.1.1 ran them.

use super::Fixture;
use crate::error::ErrorCode;
use crate::platform::netlink::DefaultNetwork;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn save(f: &Fixture, trigger: Value, action: Value) -> String {
    let saved =
        f.call("automation", "save", json!({"name": "test", "enabled": true, "trigger": trigger, "action": action}));
    saved["automation_id"].as_str().unwrap().to_owned()
}

fn rejected(f: &Fixture, trigger: Value) -> ErrorCode {
    f.fails(
        "automation",
        "save",
        json!({"name": "bad", "enabled": true, "trigger": trigger, "action": {"type": "delay", "duration_ms": 1}}),
    )
}

fn history(f: &Fixture, id: &str) -> Vec<Value> {
    let got = f.call("automation", "get", json!({"automation_id": id, "history_limit": 100}));
    got["history"].as_array().unwrap().clone()
}

/// The history once its newest run is in `state`.
fn history_once(f: &Fixture, id: &str, state: &str) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let runs = history(f, id);
        if runs.first().is_some_and(|run| run["state"] == state) {
            return runs;
        }
        assert!(Instant::now() < deadline, "no {state} run: {runs:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn admit(f: &Fixture, timed: bool) -> Option<DateTime<Utc>> {
    f.tools.automations.admit_due(&f.tools, timed).unwrap()
}

fn instant(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_arms_its_first_due_and_refuses_a_past_one() {
    let f = Fixture::new();
    let at = Utc::now() + TimeDelta::hours(1);
    let at = DateTime::parse_from_rfc3339(&instant(at)).unwrap().to_utc();
    save(&f, json!({"type": "at", "at": instant(at)}), json!({"type": "delay", "duration_ms": 1}));
    assert_eq!(admit(&f, true), Some(at));
    assert_eq!(rejected(&f, json!({"type": "at", "at": "2020-01-01T00:00:00+08:00"})), ErrorCode::InvalidArgument);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_due_runs_once_and_moves_past_now() {
    let mut f = Fixture::new();
    let id = save(&f, json!({"type": "interval", "every_ms": 60_000}), json!({"type": "delay", "duration_ms": 1}));
    let path = f.base.join(crate::tools::AUTOMATIONS_FILE);
    let mut table: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    table["automations"][0]["next_due_at"] = json!(instant(Utc::now() - TimeDelta::minutes(10)));
    std::fs::write(&path, table.to_string()).unwrap();
    f.reopen();
    admit(&f, false);
    std::thread::sleep(Duration::from_millis(200));
    assert!(history(&f, &id).is_empty(), "a time trigger waits without a wake alarm");
    admit(&f, true);
    assert_eq!(history_once(&f, &id, "completed").len(), 1);
    // A run in flight arms nothing; once it ends the next due is past now, without catching up.
    let next = admit(&f, true).unwrap();
    assert!(next > Utc::now());
    assert_eq!(history(&f, &id).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_run_is_admitted_once_and_keeps_the_due() {
    let f = Fixture::new();
    let id = save(&f, json!({"type": "interval", "every_ms": 3_600_000}), json!({"type": "delay", "duration_ms": 1}));
    let due = admit(&f, true);
    f.call("automation", "run", json!({"automation_id": id}));
    assert_eq!(f.fails("automation", "run", json!({"automation_id": id})), ErrorCode::AlreadyExists);
    assert!(f.tools.automations.run_requested());
    admit(&f, false);
    assert!(!f.tools.automations.run_requested());
    assert_eq!(history_once(&f, &id, "completed").len(), 1);
    assert_eq!(admit(&f, true), due);
    assert_eq!(history(&f, &id).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_rule_needs_a_local_start_that_exists() {
    let f = Fixture::new();
    let rule = |rrule: &str| json!({"type": "rrule", "rrule": rrule, "timezone": "America/New_York"});
    // 02:30 on 2026-03-08 falls in New York's daylight-saving gap.
    assert_eq!(rejected(&f, rule("DTSTART:20260308T023000\nRRULE:FREQ=DAILY")), ErrorCode::InvalidArgument);
    assert_eq!(rejected(&f, rule("DTSTART:20260308T033000Z\nRRULE:FREQ=DAILY")), ErrorCode::InvalidArgument);
    assert_eq!(rejected(&f, rule("FREQ=DAILY")), ErrorCode::InvalidArgument);
    assert_eq!(
        rejected(
            &f,
            json!({"type": "rrule", "rrule": "DTSTART:20260308T033000\nRRULE:FREQ=DAILY", "timezone": "Mars/Base"})
        ),
        ErrorCode::InvalidArgument
    );
    save(&f, rule("DTSTART:20260308T033000\nRRULE:FREQ=DAILY"), json!({"type": "delay", "duration_ms": 1}));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_real_default_network_change_that_matches_runs() {
    let f = Fixture::new();
    assert_eq!(rejected(&f, json!({"type": "event", "name": "screen.on"})), ErrorCode::InvalidArgument);
    let id = save(
        &f,
        json!({"type": "event", "name": "network.default_changed", "match": {"network_id": "wlan0"}}),
        json!({"type": "delay", "duration_ms": 1}),
    );
    assert!(f.tools.automations.requires_network());
    let observe = |network_id: &str, transport: Option<&str>| {
        f.tools.automations.observe_network(
            &f.tools,
            DefaultNetwork { network_id: Some(network_id.to_owned()), transport: transport.map(str::to_owned) },
        );
    };
    observe("rmnet0", None);
    observe("rmnet0", Some("cellular"));
    std::thread::sleep(Duration::from_millis(200));
    assert!(history(&f, &id).is_empty(), "a first fact or a learned transport is no change");
    observe("wlan0", Some("wifi"));
    assert_eq!(history_once(&f, &id, "completed").len(), 1);
    observe("rmnet0", Some("cellular"));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(history(&f, &id).len(), 1, "a change that does not match runs nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_stops_before_its_next_step() {
    let f = Fixture::new();
    let id = save(
        &f,
        json!({"type": "interval", "every_ms": 3_600_000}),
        json!({"type": "sequence", "children": [
            {"type": "delay", "duration_ms": 10_000},
            {"type": "set_state", "key": "reached", "value": true},
        ]}),
    );
    f.call("automation", "run", json!({"automation_id": id}));
    admit(&f, false);
    let task_id = history_once(&f, &id, "running")[0]["task_id"].as_str().unwrap().to_owned();
    f.call("task_control", "cancel", json!({"task_id": task_id}));
    history_once(&f, &id, "cancelled");
    let automation = f.call("automation", "get", json!({"automation_id": id}));
    assert_eq!(automation["automation"]["state"], json!({}));
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_running_automation_waits_for_its_run() {
    let f = Fixture::new();
    let id =
        save(&f, json!({"type": "interval", "every_ms": 3_600_000}), json!({"type": "delay", "duration_ms": 1_000}));
    f.call("automation", "run", json!({"automation_id": id}));
    admit(&f, false);
    history_once(&f, &id, "running");
    let deleted = f.call("automation", "delete", json!({"automation_id": id, "expected_revision": 1}));
    assert_eq!(deleted["deleted"], true);
    assert_eq!(f.fails("automation", "get", json!({"automation_id": id})), ErrorCode::NotFound);
    let deadline = Instant::now() + Duration::from_secs(10);
    while f.tools.tasks.running() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
    let listed = f.call("automation", "list", json!({}));
    assert_eq!(listed["automations"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_interrupts_an_unfinished_run() {
    let mut f = Fixture::new();
    let id =
        save(&f, json!({"type": "interval", "every_ms": 3_600_000}), json!({"type": "delay", "duration_ms": 30_000}));
    f.call("automation", "run", json!({"automation_id": id}));
    admit(&f, false);
    history_once(&f, &id, "running");
    f.reopen();
    assert_eq!(history(&f, &id)[0]["state"], "interrupted");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_cancels_the_task_it_waits_for() {
    use std::io::Write;
    // A download that trickles a byte at a time keeps its task running until it is cancelled.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/slow", server.local_addr().unwrap());
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = server.accept() else { return };
        let mut request = [0_u8; 1_024];
        let _ = std::io::Read::read(&mut stream, &mut request);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n");
        while stream.write_all(b"x").and_then(|()| stream.flush()).is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let f = Fixture::new();
    f.call("filesystem", "manage", json!({"operation": "mkdir", "parents": true, "target": f.path("")}));
    let id = save(
        &f,
        json!({"type": "interval", "every_ms": 3_600_000}),
        json!({"type": "call", "tool": "filesystem", "action": "download",
            "args": {"url": url, "destination": f.path("/slow.bin"), "timeout_ms": 60_000}}),
    );
    f.call("automation", "run", json!({"automation_id": id}));
    admit(&f, false);
    let run = history_once(&f, &id, "running")[0]["task_id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(10);
    let child = loop {
        let listed = f.tools.tasks.list(None, 50).unwrap();
        if let Some(child) = listed["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|task| task["task_id"].as_str())
            .find(|task_id| *task_id != run)
        {
            break child.to_owned();
        }
        assert!(Instant::now() < deadline, "the run started no task");
        std::thread::sleep(Duration::from_millis(20));
    };
    // Most of a wait is spent sleeping between looks, which is where the cancellation lands.
    std::thread::sleep(Duration::from_millis(250));
    f.call("task_control", "cancel", json!({"task_id": run}));
    history_once(&f, &id, "cancelled");
    let deadline = Instant::now() + Duration::from_secs(10);
    while f.tools.tasks.get(&child).unwrap()["state"] == "running" {
        assert!(Instant::now() < deadline, "the child task outlived its run");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(f.tools.tasks.get(&child).unwrap()["state"], "cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_step_saved_with_an_output_limit_still_loads() {
    let mut f = Fixture::new();
    let id = save(
        &f,
        json!({"type": "interval", "every_ms": 3_600_000}),
        json!({"type": "sequence", "children": [
            {"type": "call", "tool": "command", "action": "run", "args": {"command": "true", "run_as": "root"}},
        ]}),
    );
    // As 0.2.0 wrote it.
    let path = f.base.join("automations.json");
    let saved = std::fs::read_to_string(&path).unwrap();
    let old = saved.replacen(r#""run_as":"root""#, r#""run_as":"root","max_output_bytes":65536"#, 1);
    assert_ne!(old, saved);
    std::fs::write(&path, old).unwrap();
    f.reopen();
    let automation = f.call("automation", "get", json!({"automation_id": id}));
    assert_eq!(automation["automation"]["action"]["children"][0]["args"]["command"], "true");
    assert!(!std::fs::read_to_string(&path).unwrap().contains("max_output_bytes"));
}
