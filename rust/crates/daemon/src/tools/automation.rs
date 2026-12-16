//! `automation`: definitions, their triggers and their runs. The definitions and the history of
//! their runs are held in memory and written whole to `automations.json`; each run is a task.

use super::{Tools, rrule::occurrence_after, tasks::Control};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::platform::netlink::DefaultNetwork;
use crate::platform::visual_types::VisualNode;
use crate::tools::automation_types::{
    Automation, AutomationAction, AutomationCall, AutomationCompatibleCall, AutomationElementInput,
    AutomationExecutionState, AutomationExecutionSummary, AutomationSaveInput, AutomationTrigger, AutomationVisualCall,
    ConditionSource, ElementMatch, ElementOperation, ScalarValue,
};
use crate::tools::task_types::MotherTool;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

mod validate;

use validate::{evaluate_condition, require_runnable_automation_action, validate_automation};

const MAX_DEFINITIONS: usize = 256;
/// Each automation keeps its newest 100 settled runs, by trigger time.
const MAX_HISTORY_PER_AUTOMATION: usize = 100;
/// Settled runs are kept 7 days, and at most the newest 200 of them (architecture.md §5.3).
const HISTORY_RETENTION: TimeDelta = TimeDelta::days(7);
const MAX_TERMINAL_HISTORY: usize = 200;
const MAX_ACTIVE: usize = 320;
/// The longest an execution runs.
const BUDGET: Duration = Duration::from_secs(3_600);
const CHILD_TASK_POLL: Duration = Duration::from_millis(100);
const ELEMENT_POLL: Duration = Duration::from_secs(1);
const ELEMENT_MAX_NODES: u32 = 5_000;
const FOCUS_SETTLE: Duration = Duration::from_millis(300);
/// How often a run waiting for an observation looks for a stop.
const OBSERVE_POLL: Duration = Duration::from_millis(100);
pub(crate) const NETWORK_EVENT: &str = "network.default_changed";
const READY_EVENT: &str = "runtime.ready";

fn remove_legacy_state(base: &Path) -> Result<(), ToolError> {
    let failed = |error| ToolError::os(ErrorCode::IoError, "cannot remove legacy backend data", &error);
    for file in [
        "runtime-state.lock",
        "runtime-owner.json",
        "runtime-live.json",
        "runtime-live.lock",
        "runtime-reset-intent.json",
    ] {
        super::remove_absent(std::fs::remove_file(base.join(file))).map_err(failed)?;
    }
    // `artifacts/` held 0.1's published outputs; tools now keep theirs in `tmp/artifacts/`.
    for directory in ["artifacts", "diagnostics", "execution-guards"] {
        super::remove_absent(std::fs::remove_dir_all(base.join(directory))).map_err(failed)?;
    }
    super::remove_absent(std::fs::remove_file(base.join("runtime-state.json"))).map_err(failed)?;
    common::sync_directory(base).map_err(failed)
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    automation: Automation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_due_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_execution_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_requested_at: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Execution {
    automation_id: String,
    summary: AutomationExecutionSummary,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Store {
    automations: Vec<Record>,
    #[serde(default)]
    automation_executions: Vec<Execution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_default_network: Option<DefaultNetwork>,
    /// The boot this table last started in and how many boots it has seen, for `runtime.ready`.
    #[serde(default)]
    boot_id: String,
    #[serde(default)]
    host_generation: u64,
}

/// What 0.1 kept of its last start outside `runtime-state.json`.
#[derive(Deserialize)]
struct LegacyLive {
    boot_id: String,
}

#[derive(Deserialize)]
struct LegacyOwner {
    host_generation: u64,
}

/// The 0.1 table without its deleted definitions, carrying the boot 0.1 last started in so that
/// an update within one boot does not publish `runtime.ready` again.
fn import(base: &Path, mut store: Store) -> Result<Store, ToolError> {
    let failed = |error: ToolError| ToolError { reason: "cannot import legacy automations", ..error };
    store.automations.retain(|record| record.deleted_at.is_none());
    if let Some(live) = super::read_state::<LegacyLive>(&base.join("runtime-live.json")).map_err(failed)? {
        store.boot_id = live.boot_id;
    }
    if let Some(owner) = super::read_state::<LegacyOwner>(&base.join("runtime-owner.json")).map_err(failed)? {
        store.host_generation = owner.host_generation;
    }
    Ok(store)
}

/// Drops settled runs that ended 7 days ago or earlier, then the oldest beyond the newest 200.
fn prune_history(store: &mut Store, now: DateTime<Utc>) {
    let ended =
        |execution: &Execution| execution.summary.ended_at.as_deref().and_then(|ended| parse_instant(ended).ok());
    store.automation_executions.retain(|execution| {
        !terminal(execution.summary.state) || ended(execution).is_none_or(|ended| now - ended < HISTORY_RETENTION)
    });
    let mut settled = store
        .automation_executions
        .iter()
        .filter(|execution| terminal(execution.summary.state))
        .map(|execution| (ended(execution), execution.summary.execution_id.as_str().to_owned()))
        .collect::<Vec<_>>();
    settled.sort();
    let excess = settled.len().saturating_sub(MAX_TERMINAL_HISTORY);
    let removed = settled.into_iter().take(excess).map(|(_, id)| id).collect::<std::collections::BTreeSet<_>>();
    store.automation_executions.retain(|execution| !removed.contains(execution.summary.execution_id.as_str()));
}

/// One admitted run: the definition it runs and the facts its trigger gave.
struct Admitted {
    automation_id: String,
    execution_id: String,
    task_id: String,
    action: AutomationAction,
    facts: BTreeMap<String, ScalarValue>,
}

pub(crate) struct Automations {
    path: PathBuf,
    store: Mutex<Store>,
    reactor: tokio::runtime::Handle,
    closing: Mutex<bool>,
    /// Wakes the scheduler after a change it must act on.
    pub(crate) changed: tokio::sync::Notify,
    /// Whether this is the first start in this boot, which publishes `runtime.ready`.
    first_in_boot: bool,
}

/// A saved table. Command steps saved before 0.2.1 carry `max_output_bytes`, which output files
/// replaced (owner, 2026-12-14); it is dropped as the table is read and goes with the next write.
fn read_store(path: &Path) -> Result<Option<Store>, ToolError> {
    fn drop_output_limit(value: &mut Value) {
        match value {
            Value::Object(object) => {
                if object.get("tool").and_then(Value::as_str) == Some("command")
                    && let Some(Value::Object(args)) = object.get_mut("args")
                {
                    args.remove("max_output_bytes");
                }
                object.values_mut().for_each(drop_output_limit);
            }
            Value::Array(items) => items.iter_mut().for_each(drop_output_limit),
            _ => {}
        }
    }
    let Some(mut value) = super::read_state::<Value>(path)? else {
        return Ok(None);
    };
    drop_output_limit(&mut value);
    serde_json::from_value(value).map(Some).map_err(|error| ToolError {
        peer_reason: Some(format!("{}: {error}", path.display())),
        ..ToolError::new(ErrorCode::IoError, super::STATE_CORRUPT)
    })
}

impl Automations {
    /// The table in `base`, imported once from 0.1's `runtime-state.json`; runs the previous
    /// daemon left unfinished are interrupted.
    pub(crate) fn open(base: &Path, reactor: tokio::runtime::Handle) -> Result<Self, ToolError> {
        let path = base.join(super::AUTOMATIONS_FILE);
        let legacy: Option<Store> = read_store(&base.join("runtime-state.json"))
            .map_err(|error| ToolError { reason: "cannot import legacy automations", ..error })?;
        let mut store: Store = match read_store(&path)? {
            Some(store) => store,
            None => import(base, legacy.unwrap_or_default())?,
        };
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|error| ToolError::os(ErrorCode::IoError, "cannot read the boot ID", &error))?
            .trim()
            .to_owned();
        let first_in_boot = store.boot_id != boot_id;
        if first_in_boot {
            store.boot_id = boot_id;
            store.host_generation += 1;
        }
        let now = now();
        let unfinished = store
            .automation_executions
            .iter()
            .filter(|execution| !terminal(execution.summary.state))
            .map(|execution| execution.summary.execution_id.as_str().to_owned())
            .collect::<Vec<_>>();
        for execution_id in unfinished {
            settle(
                &mut store,
                &execution_id,
                Err(ToolError::new(ErrorCode::IoError, "the daemon ended while the run ran")),
                &now,
                true,
            );
        }
        let automations = Self {
            path,
            store: Mutex::new(store),
            reactor,
            closing: Mutex::new(false),
            changed: tokio::sync::Notify::new(),
            first_in_boot,
        };
        automations.persist(&mut lock(&automations.store))?;
        remove_legacy_state(base)?;
        Ok(automations)
    }

    fn persist(&self, store: &mut Store) -> Result<(), ToolError> {
        prune_history(store, Utc::now());
        let bytes = serde_json::to_vec(store)
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "cannot encode automations"))?;
        super::write_atomically(&self.path, &bytes)
    }

    /// Writes what already happened, which memory keeps either way: a failed write is logged
    /// and the next write of the whole table carries it.
    fn record(&self, store: &mut Store) {
        if let Err(error) = self.persist(store) {
            eprintln!("harnessgeekd: cannot write automations: {}", error.reason);
        }
    }

    pub(crate) fn host_generation(&self) -> u64 {
        lock(&self.store).host_generation
    }

    pub(crate) fn set_closing(&self, closing: bool) {
        *lock(&self.closing) = closing;
        self.changed.notify_one();
    }

    /// Whether an enabled automation waits for default-network changes.
    pub(crate) fn requires_network(&self) -> bool {
        lock(&self.store).automations.iter().any(|record| {
            record.deleted_at.is_none()
                && record.automation.enabled
                && matches!(&record.automation.trigger, AutomationTrigger::Event { name, .. } if name == NETWORK_EVENT)
        })
    }

    /// A run was asked for and not yet started, which keeps the daemon awake.
    pub(crate) fn run_requested(&self) -> bool {
        lock(&self.store).automations.iter().any(|record| record.run_requested_at.is_some())
    }

    /// Serializes the last idle check with admission of runs from alarms and network events.
    pub(crate) fn close_if_idle(&self, confirm: impl FnOnce() -> bool) -> Option<bool> {
        let mut closing = lock(&self.closing);
        if *closing || self.run_requested() || !confirm() {
            return None;
        }
        *closing = true;
        Some(self.requires_network())
    }

    pub(super) fn call(&self, call: AutomationCall) -> Result<Value, ToolError> {
        let timestamp = now();
        let commit = parse_instant(&timestamp)?;
        let mut live = lock(&self.store);
        let call = match call {
            AutomationCall::List(input) => return list(&live, &input),
            AutomationCall::Get(input) => return get(&live, &input),
            call => call,
        };
        // A change is made on a copy, which replaces the table once it is written.
        let mut store = live.clone();
        let result = match call {
            AutomationCall::List(_) | AutomationCall::Get(_) => unreachable!("answered above"),
            AutomationCall::Save(AutomationSaveInput::Create(input)) => {
                require_runnable_automation_action(&input.action)?;
                if store.automations.len() >= MAX_DEFINITIONS {
                    return Err(ToolError::new(ErrorCode::ResourceLimit, "Automation definition capacity is full"));
                }
                let automation = Automation {
                    automation_id: crate::id::UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
                        .map_err(|_| ToolError::new(ErrorCode::InternalError, "UUID generation failed"))?,
                    name: input.name,
                    enabled: input.enabled,
                    trigger: input.trigger,
                    action: input.action,
                    state: BTreeMap::new(),
                    revision: 1,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                };
                validate_automation(&automation)?;
                let next_due_at = scheduled_due(&automation, None, commit)?;
                store.automations.push(Record {
                    automation: automation.clone(),
                    next_due_at,
                    deleted_at: None,
                    active_execution_id: None,
                    run_requested_at: None,
                });
                json!(automation)
            }
            AutomationCall::Save(AutomationSaveInput::Update(input)) => {
                require_runnable_automation_action(&input.action)?;
                let index = visible(&store, input.automation_id.as_str())?;
                let record = &mut store.automations[index];
                let updated = Automation {
                    revision: next_revision(&record.automation, input.expected_revision)?,
                    name: input.name,
                    enabled: input.enabled,
                    trigger: input.trigger,
                    action: input.action,
                    updated_at: timestamp.clone(),
                    ..record.automation.clone()
                };
                apply(record, updated, commit)?
            }
            AutomationCall::SetEnabled(input) => {
                let index = visible(&store, input.automation_id.as_str())?;
                let record = &mut store.automations[index];
                let updated = Automation {
                    revision: next_revision(&record.automation, input.expected_revision)?,
                    enabled: input.enabled,
                    updated_at: timestamp.clone(),
                    ..record.automation.clone()
                };
                apply(record, updated, commit)?
            }
            AutomationCall::Delete(input) => {
                let id = input.automation_id.as_str().to_owned();
                let index = visible(&store, &id)?;
                let record = &mut store.automations[index];
                let revision = next_revision(&record.automation, input.expected_revision)?;
                if record.active_execution_id.is_some() {
                    record.automation.revision = revision;
                    record.deleted_at = Some(timestamp.clone());
                    record.next_due_at = None;
                } else {
                    store.automations.remove(index);
                    store.automation_executions.retain(|execution| execution.automation_id != id);
                }
                json!({"automation_id": id, "deleted": true, "previous_revision": input.expected_revision})
            }
            AutomationCall::Run(input) => {
                let index = visible(&store, input.automation_id.as_str())?;
                let record = &mut store.automations[index];
                require_runnable_automation_action(&record.automation.action)?;
                if record.active_execution_id.is_some() || record.run_requested_at.is_some() {
                    return Err(ToolError::new(ErrorCode::AlreadyExists, "Automation is already running"));
                }
                record.run_requested_at = Some(timestamp.clone());
                json!({"automation_id": input.automation_id, "run_requested": true})
            }
        };
        self.persist(&mut store)?;
        *live = store;
        drop(live);
        self.changed.notify_one();
        Ok(result)
    }

    /// Admits requested runs and due time triggers at the current instant and returns the next
    /// due to arm, leaving out an expired due whose admission was refused.
    /// Time triggers wait while `timed` is false, as they do without a wake alarm.
    /// Runs start only once their admission is written; a failed write admits nothing.
    pub(crate) fn admit_due(&self, tools: &Arc<Tools>, timed: bool) -> Result<Option<DateTime<Utc>>, ToolError> {
        let timestamp = now();
        let wall_now = parse_instant(&timestamp).unwrap_or_else(|_| Utc::now());
        let mut live = lock(&self.store);
        let mut store = live.clone();
        let mut admitted = Vec::new();
        let mut blocked = Vec::new();
        let mut cleared = false;
        for index in 0..store.automations.len() {
            let record = &store.automations[index];
            if record.run_requested_at.is_some() {
                store.automations[index].run_requested_at = None;
                cleared = true;
                if store.automations[index].deleted_at.is_none()
                    && store.automations[index].active_execution_id.is_none()
                {
                    let facts = BTreeMap::from([("manual".to_owned(), ScalarValue::Boolean(true))]);
                    match create(&mut store, index, timestamp.clone(), facts) {
                        Ok(run) => admitted.push(run),
                        Err(error) => {
                            eprintln!("harnessgeekd: automation run refused: {}", error.reason)
                        }
                    }
                }
                continue;
            }
            let Some(due) = armable(record).filter(|_| timed) else {
                continue;
            };
            if due > wall_now {
                continue;
            }
            // A due the bounded search cannot advance is removed rather than admitted again.
            let next = next_due_after(&record.automation.trigger, due, wall_now).ok().flatten().map(format_instant);
            let triggered = record.next_due_at.clone().unwrap_or_default();
            match create(&mut store, index, triggered, BTreeMap::new()) {
                Ok(run) => {
                    store.automations[index].next_due_at = next;
                    admitted.push(run);
                }
                Err(error) => {
                    eprintln!("harnessgeekd: automation run refused: {}", error.reason);
                    blocked.push(index);
                }
            }
        }
        let earliest = store
            .automations
            .iter()
            .enumerate()
            .filter_map(|(index, record)| armable(record).filter(|due| *due > wall_now || !blocked.contains(&index)))
            .min();
        if !admitted.is_empty() || cleared {
            self.persist(&mut store)?;
        }
        *live = store;
        drop(live);
        admitted.into_iter().for_each(|run| start(tools, run));
        Ok(earliest)
    }

    /// Admits every enabled automation of `event` whose `match` accepts `facts`.
    pub(crate) fn admit_event(&self, tools: &Arc<Tools>, event: &str, facts: &BTreeMap<String, ScalarValue>) {
        let timestamp = now();
        let mut live = lock(&self.store);
        let mut store = live.clone();
        let mut admitted = Vec::new();
        for index in 0..store.automations.len() {
            if !accepts(&store.automations[index], event, facts)
                || store.automations[index].active_execution_id.is_some()
            {
                continue;
            }
            match create(&mut store, index, timestamp.clone(), facts.clone()) {
                Ok(run) => admitted.push(run),
                Err(error) => eprintln!("harnessgeekd: automation run refused: {}", error.reason),
            }
        }
        if admitted.is_empty() {
            return;
        }
        if let Err(error) = self.persist(&mut store) {
            eprintln!("harnessgeekd: {event} admitted nothing: {}", error.reason);
            return;
        }
        *live = store;
        drop(live);
        admitted.into_iter().for_each(|run| start(tools, run));
    }

    /// `runtime.ready` once per boot.
    pub(crate) fn publish_ready(&self, tools: &Arc<Tools>) {
        if self.first_in_boot {
            let generation = lock(&self.store).host_generation;
            let facts = BTreeMap::from([
                ("host".to_owned(), ScalarValue::String("magisk_backend".to_owned())),
                ("host_generation".to_owned(), ScalarValue::Integer(generation as i64)),
            ]);
            self.admit_event(tools, READY_EVENT, &facts);
        }
    }

    /// Records one observation of the default network and admits the automations a change runs.
    pub(crate) fn observe_network(&self, tools: &Arc<Tools>, observed: DefaultNetwork) {
        let closing = lock(&self.closing);
        if *closing {
            return;
        }
        let changed = {
            let mut store = lock(&self.store);
            let previous = store.last_default_network.clone();
            if previous.as_ref().is_some_and(|previous| {
                *previous == observed
                    || (observed.network_id.is_some()
                        && previous.network_id == observed.network_id
                        && observed.transport.is_none())
            }) {
                return;
            }
            // Learning the transport of an interface already known is not a change.
            let changed = previous.is_some_and(|previous| {
                observed.network_id.is_none()
                    || previous.network_id != observed.network_id
                    || previous.transport.is_some()
            });
            store.last_default_network = Some(observed.clone());
            self.record(&mut store);
            changed
        };
        if changed {
            let facts = [("network_id", observed.network_id), ("transport", observed.transport)]
                .into_iter()
                .filter_map(|(name, value)| Some((name.to_owned(), ScalarValue::String(value?))))
                .collect();
            self.admit_event(tools, NETWORK_EVENT, &facts);
        }
    }

    fn set_state(
        &self,
        automation_id: &str,
        execution_id: &str,
        key: &str,
        value: &ScalarValue,
    ) -> Result<(), ToolError> {
        let mut live = lock(&self.store);
        let mut store = live.clone();
        let record = store
            .automations
            .iter_mut()
            .find(|record| record.automation.automation_id.as_str() == automation_id)
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "Automation not found"))?;
        if record.active_execution_id.as_deref() != Some(execution_id) {
            return Err(ToolError::new(ErrorCode::StaleAuthority, "execution does not own this Automation state"));
        }
        if key.is_empty() || key.len() > 64 || key.contains('\0') {
            return Err(ToolError::invalid("Automation state key is out of bounds"));
        }
        if matches!(value, ScalarValue::String(text) if text.len() > 4_096) {
            return Err(ToolError::invalid("Automation state value is out of bounds"));
        }
        let state = &mut record.automation.state;
        if !state.contains_key(key) && state.len() >= 64 {
            return Err(ToolError::new(ErrorCode::ResourceLimit, "Automation state capacity is full"));
        }
        state.insert(key.to_owned(), value.clone());
        self.persist(&mut store)?;
        *live = store;
        Ok(())
    }

    fn started(&self, execution_id: &str) -> Option<BTreeMap<String, ScalarValue>> {
        let mut store = lock(&self.store);
        let timestamp = now();
        let execution = store
            .automation_executions
            .iter_mut()
            .find(|execution| execution.summary.execution_id.as_str() == execution_id)?;
        execution.summary.state = AutomationExecutionState::Running;
        execution.summary.started_at = Some(timestamp);
        let automation_id = execution.automation_id.clone();
        let state = store
            .automations
            .iter()
            .find(|record| record.automation.automation_id.as_str() == automation_id)
            .map(|record| record.automation.state.clone());
        self.record(&mut store);
        state
    }

    fn record_session_id(&self, execution_id: &str, session_id: crate::id::UuidV4) {
        let mut store = lock(&self.store);
        if let Some(execution) = store
            .automation_executions
            .iter_mut()
            .find(|execution| execution.summary.execution_id.as_str() == execution_id)
        {
            execution.summary.session_id = Some(session_id);
            self.record(&mut store);
        }
    }

    fn finished(&self, execution_id: &str, outcome: &Result<(), ToolError>) {
        let mut store = lock(&self.store);
        settle(&mut store, execution_id, outcome.clone(), &now(), false);
        self.record(&mut store);
        drop(store);
        self.changed.notify_one();
    }
}

fn list(store: &Store, input: &crate::tools::automation_types::AutomationListInput) -> Result<Value, ToolError> {
    if !(1..=500).contains(&input.limit) {
        return Err(ToolError::invalid("Automation list limit is out of bounds"));
    }
    let mut automations = store
        .automations
        .iter()
        .filter(|record| record.deleted_at.is_none())
        .map(|record| {
            let automation = &record.automation;
            let mut summary = json!({
                "automation_id": automation.automation_id,
                "name": automation.name,
                "enabled": automation.enabled,
                "revision": automation.revision,
                "updated_at": automation.updated_at,
            });
            if let Some(last) = history(store, automation.automation_id.as_str()).into_iter().next() {
                summary["last_execution"] = json!(last);
            }
            summary
        })
        .collect::<Vec<_>>();
    automations.sort_by(|left, right| {
        (right["updated_at"].as_str(), right["automation_id"].as_str())
            .cmp(&(left["updated_at"].as_str(), left["automation_id"].as_str()))
    });
    automations.truncate(input.limit as usize);
    Ok(json!({"automations": automations}))
}

fn get(store: &Store, input: &crate::tools::automation_types::AutomationGetInput) -> Result<Value, ToolError> {
    if !(1..=100).contains(&input.history_limit) {
        return Err(ToolError::invalid("Automation history limit is out of bounds"));
    }
    let index = visible(store, input.automation_id.as_str())?;
    let mut history = history(store, input.automation_id.as_str());
    history.truncate(input.history_limit as usize);
    Ok(json!({"automation": store.automations[index].automation, "history": history}))
}

fn terminal(state: AutomationExecutionState) -> bool {
    !matches!(state, AutomationExecutionState::Queued | AutomationExecutionState::Running)
}

/// Settles one run, releases its automation and keeps its newest 100 settled runs; the last run
/// of a deleted automation takes its tombstone and history with it.
fn settle(store: &mut Store, execution_id: &str, outcome: Result<(), ToolError>, timestamp: &str, interrupted: bool) {
    let Some(execution) = store
        .automation_executions
        .iter_mut()
        .find(|execution| execution.summary.execution_id.as_str() == execution_id)
    else {
        return;
    };
    let summary = &mut execution.summary;
    summary.ended_at = Some(timestamp.to_owned());
    summary.state = match &outcome {
        _ if interrupted => AutomationExecutionState::Interrupted,
        Ok(()) => AutomationExecutionState::Completed,
        Err(error) if error.code == ErrorCode::Cancelled => AutomationExecutionState::Cancelled,
        Err(_) => AutomationExecutionState::Failed,
    };
    summary.error_code = outcome.err().map(|error| json!(error.code).as_str().unwrap_or_default().to_owned());
    let automation_id = execution.automation_id.clone();
    let Some(index) =
        store.automations.iter().position(|record| record.automation.automation_id.as_str() == automation_id)
    else {
        return;
    };
    if store.automations[index].deleted_at.is_some() {
        store.automations.remove(index);
        store.automation_executions.retain(|execution| execution.automation_id != automation_id);
        return;
    }
    store.automations[index].active_execution_id = None;
    let mut own = store
        .automation_executions
        .iter()
        .filter(|execution| execution.automation_id == automation_id && terminal(execution.summary.state))
        .map(|execution| (execution.summary.triggered_at.clone(), execution.summary.execution_id.as_str().to_owned()))
        .collect::<Vec<_>>();
    own.sort();
    let excess = own.len().saturating_sub(MAX_HISTORY_PER_AUTOMATION);
    let removed = own.into_iter().take(excess).map(|(_, id)| id).collect::<std::collections::BTreeSet<_>>();
    store.automation_executions.retain(|execution| !removed.contains(execution.summary.execution_id.as_str()));
}

/// Makes a queued run the automation's one active run.
fn create(
    store: &mut Store,
    index: usize,
    triggered_at: String,
    facts: BTreeMap<String, ScalarValue>,
) -> Result<Admitted, ToolError> {
    let automation = store.automations[index].automation.clone();
    require_runnable_automation_action(&automation.action)?;
    if store.automation_executions.iter().filter(|execution| !terminal(execution.summary.state)).count() >= MAX_ACTIVE {
        return Err(ToolError::new(ErrorCode::ResourceLimit, "Automation admission capacity is full"));
    }
    let id = || {
        crate::id::UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "UUID generation failed"))
    };
    let (execution_id, task_id) = (id()?, id()?);
    store.automation_executions.push(Execution {
        automation_id: automation.automation_id.as_str().to_owned(),
        summary: AutomationExecutionSummary {
            execution_id: execution_id.clone(),
            task_id: task_id.clone(),
            state: AutomationExecutionState::Queued,
            triggered_at,
            started_at: None,
            ended_at: None,
            error_code: None,
            session_id: None,
        },
    });
    store.automations[index].active_execution_id = Some(execution_id.as_str().to_owned());
    Ok(Admitted {
        automation_id: automation.automation_id.as_str().to_owned(),
        execution_id: execution_id.as_str().to_owned(),
        task_id: task_id.as_str().to_owned(),
        action: automation.action,
        facts,
    })
}

fn start(tools: &Arc<Tools>, run: Admitted) {
    let runner = Arc::clone(tools);
    let task_id = run.task_id.clone();
    let execution_id = run.execution_id.clone();
    let started = tools.tasks.start_as(task_id, MotherTool::Automation, "execution", move |_, control, _| {
        let Some(mut state) = runner.automations.started(&run.execution_id) else {
            return Err(ToolError::new(ErrorCode::NotFound, "AutomationExecution not found"));
        };
        let mut execution = Run {
            tools: &runner,
            control,
            automation_id: &run.automation_id,
            execution_id: &run.execution_id,
            started: Instant::now(),
            screen: None,
        };
        let mut result = BTreeMap::new();
        let outcome = execution.visit(&run.action, &mut state, &run.facts, &mut result);
        drop(execution);
        runner.automations.finished(&run.execution_id, &outcome);
        outcome
            .map(|()| json!({"automation_id": run.automation_id, "execution_id": run.execution_id, "completed": true}))
    });
    if let Err(error) = started {
        tools.automations.finished(&execution_id, &Err(error));
    }
}

/// One running execution walking its action tree.
struct Run<'a> {
    tools: &'a Arc<Tools>,
    control: &'a Arc<Control>,
    automation_id: &'a str,
    execution_id: &'a str,
    started: Instant,
    screen: Option<Arc<crate::tools::screen::ScreenPermit>>,
}

fn cancelled() -> ToolError {
    ToolError::new(ErrorCode::Cancelled, "AutomationExecution was cancelled")
}

fn call_encoding_failed() -> ToolError {
    ToolError::new(ErrorCode::InternalError, "Automation Call encoding failed")
}

fn call_failed(error: crate::tools::error::PublicError) -> ToolError {
    let mut details = error.details.unwrap_or_default();
    if details.contains_key("field") {
        return call_encoding_failed();
    }
    let peer_reason = match details.remove("reason") {
        Some(crate::tools::error::ErrorDetailValue::String(reason)) => Some(reason),
        _ => None,
    };
    ToolError { peer_reason, ..ToolError::new(error.code, "Automation Call failed") }
}

impl Run<'_> {
    fn remaining(&self) -> Duration {
        BUDGET.saturating_sub(self.started.elapsed())
    }

    /// Ends the run on cancellation or once its budget is spent.
    fn checkpoint(&self) -> Result<(), ToolError> {
        if self.control.cancelled() {
            return Err(cancelled());
        }
        if self.remaining().is_zero() {
            return Err(ToolError::new(ErrorCode::Timeout, "Automation execution budget expired"));
        }
        Ok(())
    }

    fn sleep(&self, duration: Duration) -> Result<(), ToolError> {
        if self.control.sleep(duration.min(self.remaining())) {
            return Err(cancelled());
        }
        self.checkpoint()
    }

    fn visit(
        &mut self,
        action: &AutomationAction,
        state: &mut BTreeMap<String, ScalarValue>,
        trigger: &BTreeMap<String, ScalarValue>,
        result: &mut BTreeMap<String, ScalarValue>,
    ) -> Result<(), ToolError> {
        self.checkpoint()?;
        match action {
            AutomationAction::LegacyVisual { .. } => require_runnable_automation_action(action),
            AutomationAction::Call { call, on_failure } => {
                let (failure, exit_code) = match self.call(call) {
                    Ok((failure, exit_code)) => {
                        (failure.map(|code| ToolError::new(code, "Automation Call did not succeed")), exit_code)
                    }
                    Err(error) => (Some(error), None),
                };
                // Cancellation and the budget end the run whatever the step allows.
                self.checkpoint()?;
                *result = facts(failure.as_ref(), exit_code);
                match failure {
                    Some(error) if on_failure.is_stop() => Err(error),
                    _ => Ok(()),
                }
            }
            AutomationAction::Agent { agent, prompt } => {
                let session_id = (self.tools.start_agent)(agent, prompt)?;
                self.tools.automations.record_session_id(self.execution_id, session_id);
                *result = facts(None, None);
                self.checkpoint()
            }
            AutomationAction::Sequence { children } => {
                children.iter().try_for_each(|child| self.visit(child, state, trigger, result))
            }
            AutomationAction::Conditional { condition, then, else_action } => {
                let values = match condition.source {
                    ConditionSource::State => &*state,
                    ConditionSource::Trigger => trigger,
                    ConditionSource::Result => &*result,
                };
                if evaluate_condition(condition, values) {
                    self.visit(then, state, trigger, result)
                } else if let Some(else_action) = else_action {
                    self.visit(else_action, state, trigger, result)
                } else {
                    Ok(())
                }
            }
            AutomationAction::Repeat { count, action, delay_ms } => {
                for index in 0..*count {
                    self.visit(action, state, trigger, result)?;
                    if index + 1 < *count && *delay_ms > 0 {
                        self.delay(*delay_ms)?;
                    }
                }
                Ok(())
            }
            AutomationAction::Delay { duration_ms } => self.delay(*duration_ms),
            AutomationAction::SetState { key, value } => {
                self.tools.automations.set_state(self.automation_id, self.execution_id, key, value)?;
                state.insert(key.clone(), value.clone());
                Ok(())
            }
        }
    }

    fn delay(&self, duration_ms: u64) -> Result<(), ToolError> {
        let duration = Duration::from_millis(duration_ms);
        let over = duration > self.remaining();
        self.sleep(duration)?;
        if over {
            return Err(ToolError::new(ErrorCode::Timeout, "Automation execution budget expired"));
        }
        Ok(())
    }

    /// One saved call through the ordinary tool path; a call that starts a task is awaited. Its
    /// failure code when it answered without succeeding, and a command's exit code.
    fn call(&mut self, call: &AutomationCompatibleCall) -> Result<(Option<ErrorCode>, Option<i32>), ToolError> {
        let lease_id = if matches!(call, AutomationCompatibleCall::Visual { .. }) {
            if self.screen.is_none() {
                self.screen = Some(self.hold_screen()?);
            }
            self.screen.as_ref().map(|screen| json!(screen.id()))
        } else {
            None
        };
        if let AutomationCompatibleCall::Visual { call: AutomationVisualCall::Element(input) } = call {
            return self.element(input, lease_id.unwrap_or_default()).map(|()| (None, None));
        }
        let mut payload = serde_json::to_value(call).map_err(|_| call_encoding_failed())?;
        let mut input =
            payload.as_object_mut().and_then(|object| object.remove("args")).ok_or_else(call_encoding_failed)?;
        let tool = payload["tool"].as_str().ok_or_else(call_encoding_failed)?;
        let action = payload["action"].as_str().ok_or_else(call_encoding_failed)?;
        if let Some(lease_id) = lease_id
            && action == "interact"
        {
            input["lease_id"] = lease_id;
        }
        let mut result = self.call_tool(tool, action, input)?;
        if let Some(task_id) = result["task_id"].as_str().map(str::to_owned) {
            result = self.await_task(&task_id)?;
        }
        if result.get("execution_class").is_some() && result.get("requested_run_as").is_some() {
            let failure = (result["state"] == "failed").then(|| {
                if result["failure_code"] == "TIMEOUT" { ErrorCode::Timeout } else { ErrorCode::ExecutionFailed }
            });
            return Ok((failure, result["exit_code"].as_i64().map(|code| code as i32)));
        }
        Ok((None, None))
    }

    fn call_tool(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolError> {
        self.tools.call(tool, action, input).map_err(call_failed)
    }

    /// One observation of the screen's nodes, waited for only until the run stops or `deadline`
    /// passes (then `None`). An observation left behind ends and cleans up within its own bound.
    fn observe(&self, deadline: Option<Instant>) -> Result<Option<Result<Value, ToolError>>, ToolError> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let tools = Arc::clone(self.tools);
        std::thread::spawn(move || {
            let observed = tools.call(
                "visual",
                "observe",
                json!({"include_image": false, "include_nodes": true, "max_nodes": ELEMENT_MAX_NODES}),
            );
            let _ = sender.send(observed.map_err(call_failed));
        });
        loop {
            self.checkpoint()?;
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(None);
            }
            match receiver.recv_timeout(OBSERVE_POLL) {
                Ok(observed) => return Ok(Some(observed)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ToolError::new(
                        ErrorCode::InternalError,
                        "the screen observation ended without a result",
                    ));
                }
            }
        }
    }

    /// Waits for a task the run started; stopping the run cancels it first.
    fn await_task(&self, task_id: &str) -> Result<Value, ToolError> {
        loop {
            let task =
                self.tools.tasks.get(task_id).ok_or_else(|| ToolError::new(ErrorCode::NotFound, "Task not found"))?;
            match task["state"].as_str() {
                Some("completed") => return Ok(task["result"].clone()),
                Some("failed") if task.get("result").is_some() => return Ok(task["result"].clone()),
                Some("failed" | "cancelled" | "interrupted") => {
                    let code =
                        serde_json::from_value(task["error"]["code"].clone()).unwrap_or(ErrorCode::ExecutionFailed);
                    return Err(ToolError::new(code, "Automation child Task did not complete"));
                }
                _ => {}
            }
            if let Err(stop) = self.checkpoint().and_then(|()| self.sleep(CHILD_TASK_POLL.min(self.remaining()))) {
                self.tools.tasks.cancel(task_id);
                return Err(stop);
            }
        }
    }

    /// Waits for the screen until the run is cancelled or out of budget.
    fn hold_screen(&self) -> Result<Arc<crate::tools::screen::ScreenPermit>, ToolError> {
        let permit = self.tools.automations.reactor.block_on(async {
            tokio::select! {
                biased;
                () = self.control.wait_cancelled() => Err(cancelled()),
                held = tokio::time::timeout(self.remaining(), self.tools.screen.input.hold()) => {
                    held.map_err(|_| ToolError::new(
                        ErrorCode::Timeout, "automation timed out waiting for the screen",
                    ))?
                }
            }
        })?;
        self.checkpoint()?;
        Ok(permit)
    }

    /// Observes until a node matches, then acts on it through that same observation.
    fn element(&mut self, input: &AutomationElementInput, lease_id: Value) -> Result<(), ToolError> {
        let deadline = Instant::now() + Duration::from_millis(input.wait_ms);
        // A screen that cannot be read yet is waited out like an element that is not there yet.
        let mut absent = ToolError::new(ErrorCode::NotFound, "no element matches");
        let mut first = true;
        loop {
            self.checkpoint()?;
            if !first && Instant::now() >= deadline {
                return Err(absent);
            }
            first = false;
            let Some(observed) = self.observe((input.wait_ms > 0).then_some(deadline))? else {
                return Err(absent);
            };
            match observed {
                Ok(observation) if observation.get("nodes").is_some() => {
                    if let Some(interactions) = interactions(&observation, input) {
                        for (index, interaction) in interactions.into_iter().enumerate() {
                            if index > 0 {
                                // The editor a press focused takes a moment to accept text.
                                self.sleep(FOCUS_SETTLE)?;
                            }
                            self.checkpoint()?;
                            if input.wait_ms > 0 && Instant::now() >= deadline {
                                return Err(ToolError::new(ErrorCode::Timeout, "element interaction exceeded wait_ms"));
                            }
                            let mut interaction = interaction;
                            interaction["lease_id"] = lease_id.clone();
                            self.call_tool("visual", "interact", interaction)?;
                        }
                        return Ok(());
                    }
                }
                Ok(_) => absent = ToolError::new(ErrorCode::CapabilityUnavailable, "screen nodes are unavailable"),
                Err(error) if matches!(error.code, ErrorCode::Cancelled | ErrorCode::Timeout) => {
                    return Err(error);
                }
                Err(error) => absent = error,
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(absent);
            }
            self.sleep(ELEMENT_POLL.min(left))?;
            if Instant::now() >= deadline {
                return Err(absent);
            }
        }
    }
}

fn facts(failure: Option<&ToolError>, exit_code: Option<i32>) -> BTreeMap<String, ScalarValue> {
    let mut facts = BTreeMap::from([("succeeded".to_owned(), ScalarValue::Boolean(failure.is_none()))]);
    if let Some(error) = failure {
        facts.insert(
            "error_code".to_owned(),
            ScalarValue::String(json!(error.code).as_str().unwrap_or_default().to_owned()),
        );
    }
    if let Some(exit_code) = exit_code {
        facts.insert("exit_code".to_owned(), ScalarValue::Integer(i64::from(exit_code)));
    }
    facts
}

/// The interactions an element step performs on the first matching, enabled, visible node of one
/// observation at the centre of its visible area; text then goes to the editor that press focused.
fn interactions(observation: &Value, input: &AutomationElementInput) -> Option<Vec<Value>> {
    if observation["interact"]["coordinate"] != true {
        return None;
    }
    let width = i64::try_from(observation["display"]["width"].as_u64()?).ok().filter(|&w| w > 0)?;
    let height = i64::try_from(observation["display"]["height"].as_u64()?).ok().filter(|&h| h > 0)?;
    let nodes: Vec<VisualNode> = serde_json::from_value(observation["nodes"].clone()).ok()?;
    let node = nodes.iter().find(|node| {
        node.enabled != Some(false)
            && node.bounds.on_display(width, height)
            && matches(node, input.by, &input.value)
    })?;
    let point = |low: i32, high: i32, limit: i64| -> Option<u32> {
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        let (low, high) = (low.max(0), high.min(limit));
        (low < high).then(|| u32::try_from(low + (high - low) / 2).unwrap_or(0))
    };
    let x = point(node.bounds.left, node.bounds.right, width)?;
    let y = point(node.bounds.top, node.bounds.bottom, height)?;
    let observation_id = &observation["observation_id"];
    Some(match input.operation {
        ElementOperation::Text => vec![
            json!({"operation": "tap", "observation_id": observation_id, "x": x, "y": y}),
            json!({"operation": "text", "observation_id": observation_id, "text": input.text.clone().unwrap_or_default()}),
        ],
        ElementOperation::LongPress => {
            vec![json!({"operation": "long_press", "observation_id": observation_id, "x": x, "y": y})]
        }
        ElementOperation::Tap => {
            vec![json!({"operation": "tap", "observation_id": observation_id, "x": x, "y": y})]
        }
    })
}

fn matches(node: &VisualNode, by: ElementMatch, value: &str) -> bool {
    let value = value.trim();
    match by {
        ElementMatch::Text => node.text.as_deref().is_some_and(|text| text.trim() == value),
        ElementMatch::TextContains => [node.text.as_deref(), node.content_description.as_deref()]
            .into_iter()
            .flatten()
            .any(|text| text.contains(value)),
        ElementMatch::Description => node.content_description.as_deref().is_some_and(|text| text.trim() == value),
        ElementMatch::ResourceId => node
            .resource_id
            .as_deref()
            .is_some_and(|id| id == value || id.rsplit_once(":id/").is_some_and(|(_, name)| name == value)),
    }
}

fn visible(store: &Store, automation_id: &str) -> Result<usize, ToolError> {
    store
        .automations
        .iter()
        .position(|record| record.deleted_at.is_none() && record.automation.automation_id.as_str() == automation_id)
        .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "Automation not found"))
}

fn next_revision(automation: &Automation, expected: u64) -> Result<u64, ToolError> {
    if automation.revision != expected {
        return Err(ToolError::new(ErrorCode::RevisionConflict, "Automation revision does not match"));
    }
    expected.checked_add(1).ok_or_else(|| ToolError::new(ErrorCode::ResourceLimit, "revision exhausted"))
}

fn apply(record: &mut Record, updated: Automation, commit: DateTime<Utc>) -> Result<Value, ToolError> {
    validate_automation(&updated)?;
    record.next_due_at = scheduled_due(&updated, Some(record), commit)?;
    record.automation = updated;
    Ok(json!(record.automation))
}

/// The due a committed definition carries: kept while an enabled automation keeps its trigger,
/// computed again otherwise, none when disabled.
fn scheduled_due(
    updated: &Automation,
    previous: Option<&Record>,
    commit: DateTime<Utc>,
) -> Result<Option<String>, ToolError> {
    if !updated.enabled {
        return Ok(None);
    }
    if let Some(previous) = previous
        && previous.automation.enabled
        && previous.automation.trigger == updated.trigger
        && previous.next_due_at.is_some()
    {
        return Ok(previous.next_due_at.clone());
    }
    let due = match &updated.trigger {
        AutomationTrigger::At { at } => {
            let at = parse_instant(at)?;
            if at <= commit {
                return Err(ToolError::invalid("Automation at instant is not after the commit instant"));
            }
            Some(at)
        }
        AutomationTrigger::Interval { every_ms } => Some(add_millis(commit, *every_ms)?),
        AutomationTrigger::Rrule { rrule, timezone } => Some(
            occurrence_after(rrule, timezone, commit)?
                .ok_or_else(|| ToolError::invalid("Automation RRULE has no occurrence after the commit instant"))?,
        ),
        AutomationTrigger::Event { .. } => None,
    };
    Ok(due.map(format_instant))
}

/// The due that follows `due` once it ran at `now`: missed occurrences coalesce into the first
/// one after `now`; `at` and events have none.
fn next_due_after(
    trigger: &AutomationTrigger,
    due: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, ToolError> {
    match trigger {
        AutomationTrigger::At { .. } | AutomationTrigger::Event { .. } => Ok(None),
        AutomationTrigger::Interval { every_ms } => {
            let every =
                i64::try_from(*every_ms).map_err(|_| ToolError::invalid("Automation interval is out of bounds"))?;
            let elapsed = (now - due).num_milliseconds();
            let steps = if elapsed < 0 { 1 } else { elapsed / every + 1 };
            steps
                .checked_mul(every)
                .and_then(TimeDelta::try_milliseconds)
                .and_then(|delta| due.checked_add_signed(delta))
                .map(Some)
                .ok_or_else(|| ToolError::invalid("Automation due arithmetic overflow"))
        }
        AutomationTrigger::Rrule { rrule, timezone } => occurrence_after(rrule, timezone, now),
    }
}

/// The time due of a record that may run now: not busy, disabled, deleted or event-triggered.
fn armable(record: &Record) -> Option<DateTime<Utc>> {
    if record.deleted_at.is_some()
        || !record.automation.enabled
        || record.active_execution_id.is_some()
        || matches!(record.automation.trigger, AutomationTrigger::Event { .. })
    {
        return None;
    }
    parse_instant(record.next_due_at.as_deref()?).ok()
}

fn accepts(record: &Record, event: &str, facts: &BTreeMap<String, ScalarValue>) -> bool {
    record.deleted_at.is_none()
        && record.automation.enabled
        && matches!(&record.automation.trigger, AutomationTrigger::Event { name, r#match }
            if name == event && r#match.as_ref().is_none_or(|wanted| wanted.iter().all(|(key, value)| facts.get(key) == Some(value))))
}

fn history(store: &Store, automation_id: &str) -> Vec<AutomationExecutionSummary> {
    let mut summaries = store
        .automation_executions
        .iter()
        .filter(|execution| execution.automation_id == automation_id)
        .map(|execution| execution.summary.clone())
        .collect::<Vec<_>>();
    summaries.sort_by(|left, right| {
        (&right.triggered_at, right.execution_id.as_str()).cmp(&(&left.triggered_at, left.execution_id.as_str()))
    });
    summaries
}

fn parse_instant(value: &str) -> Result<DateTime<Utc>, ToolError> {
    DateTime::parse_from_rfc3339(value)
        .map(|instant| instant.with_timezone(&Utc))
        .map_err(|_| ToolError::invalid("Automation instant is not RFC3339"))
}

fn add_millis(instant: DateTime<Utc>, millis: u64) -> Result<DateTime<Utc>, ToolError> {
    i64::try_from(millis)
        .ok()
        .and_then(TimeDelta::try_milliseconds)
        .and_then(|delta| instant.checked_add_signed(delta))
        .ok_or_else(|| ToolError::invalid("Automation due arithmetic overflow"))
}

pub(crate) fn format_instant(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now() -> String {
    format_instant(Utc::now())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Admits runs as their triggers come: on every change to the table, at each alarm the
/// supervisor delivers and on each default-network change, which is watched only while an
/// enabled automation waits for one.
pub(crate) struct Scheduler {
    tools: Arc<Tools>,
    wake: Option<crate::platform::supervisor::SupervisorAlarmWake>,
    helper: std::sync::Arc<crate::platform::helper::FrameworkProvider>,
    armed: Option<Option<i64>>,
    watch: Option<crate::platform::netlink::RouteWatch>,
    /// An admission or the network watch failed: the next pass comes 30 seconds later.
    retry: bool,
}

impl Scheduler {
    pub(crate) fn new(
        tools: Arc<Tools>,
        wake: Option<crate::platform::supervisor::SupervisorAlarmWake>,
        helper: std::sync::Arc<crate::platform::helper::FrameworkProvider>,
    ) -> Self {
        Self { tools, wake, helper, armed: None, watch: None, retry: false }
    }

    /// One pass: admits what is due, arms the next due and keeps the network watch as needed.
    pub(crate) fn pass(&mut self) {
        let closing = lock(&self.tools.automations.closing);
        if *closing {
            return;
        }
        let next = match self.tools.automations.admit_due(&self.tools, self.wake.is_some()) {
            Ok(next) => next.map(|due| due.timestamp_millis().max(1)),
            Err(error) => {
                eprintln!("harnessgeekd: cannot admit due automations: {}", error.reason);
                self.retry = true;
                // Still acknowledge any delivered alarm wake so the supervisor does not wedge awaiting ready.
                if let Some(wake) = &self.wake {
                    let retry_ms = Utc::now().timestamp_millis().saturating_add(30_000).max(1);
                    let _ = wake.project(Some(retry_ms));
                    self.armed = None;
                }
                return;
            }
        };
        if let Some(wake) = &self.wake
            && self.armed != Some(next)
        {
            self.armed = match wake.project(next) {
                Ok(()) => Some(next),
                Err(error) => {
                    eprintln!("harnessgeekd: cannot arm the automation alarm: {}", error.reason);
                    None
                }
            };
        }
        drop(closing);
        let required = self.tools.automations.requires_network();
        self.retry = false;
        if !required {
            self.watch = None;
        } else if self.watch.is_none() {
            let tools = Arc::clone(&self.tools);
            let sink = move |observed: DefaultNetwork| {
                let facts = [&observed.network_id, &observed.transport];
                if facts.iter().any(|fact| fact.as_ref().is_some_and(|fact| fact.is_empty() || fact.len() > 128)) {
                    eprintln!("harnessgeekd: a default-network fact is out of bounds");
                    return;
                }
                tools.automations.observe_network(&tools, observed);
            };
            match crate::platform::netlink::watch_default_network(self.helper.clone(), sink) {
                Ok(watch) => self.watch = Some(watch),
                Err(error) => {
                    eprintln!("harnessgeekd: cannot watch the default network: {}", error.reason);
                    self.retry = true;
                }
            }
        }
    }

    pub(crate) async fn run(mut self) {
        loop {
            let wake = self.wake.as_ref();
            let fired = async move {
                match wake {
                    Some(wake) => wake.fired().await,
                    None => std::future::pending().await,
                }
            };
            let alarm = tokio::select! {
                () = fired => true,
                () = self.tools.automations.changed.notified() => false,
                () = tokio::time::sleep(Duration::from_secs(30)), if self.retry => false,
            };
            if alarm {
                // A fired alarm is armed again even when the next due is the same.
                self.armed = None;
            }
            self.pass();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory, removed when dropped, also when the test fails.
    struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn directory() -> Scratch {
        let path = std::env::temp_dir().join(format!("hg-automation-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn open(base: &Path) -> Automations {
        Automations::open(base, tokio::runtime::Handle::current()).unwrap()
    }

    fn call(automations: &Automations, call: Value) -> Result<Value, ToolError> {
        automations.call(serde_json::from_value(call).unwrap())
    }

    fn create(name: &str) -> Value {
        json!({"action": "save", "input": {
            "name": name,
            "enabled": false,
            "trigger": {"type": "interval", "every_ms": 3_600_000},
            "action": {"type": "delay", "duration_ms": 1},
        }})
    }

    fn names(automations: &Automations) -> Vec<String> {
        let listed = call(automations, json!({"action": "list", "input": {}})).unwrap();
        let mut names = listed["automations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|automation| automation["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    fn boot_id() -> String {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap().trim().to_owned()
    }

    fn uuid() -> crate::id::UuidV4 {
        crate::id::UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string()).unwrap()
    }

    fn settled(automation_id: &str, ended_at: DateTime<Utc>) -> Execution {
        Execution {
            automation_id: automation_id.to_owned(),
            summary: AutomationExecutionSummary {
                execution_id: uuid(),
                task_id: uuid(),
                state: AutomationExecutionState::Completed,
                triggered_at: format_instant(ended_at),
                started_at: None,
                ended_at: Some(format_instant(ended_at)),
                error_code: None,
                session_id: None,
            },
        }
    }

    #[tokio::test]
    async fn a_change_that_cannot_be_written_is_refused_and_not_kept() {
        let base = directory();
        let automations = open(&base);
        call(&automations, create("kept")).unwrap();
        // A rename onto a directory that is not empty fails, even as root.
        let file = base.join(super::super::AUTOMATIONS_FILE);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("blocked")).unwrap();
        let error = call(&automations, create("lost")).unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(names(&automations), ["kept"]);
        std::fs::remove_dir_all(&file).unwrap();
        call(&automations, create("later")).unwrap();
        drop(automations);
        assert_eq!(names(&open(&base)), ["kept", "later"]);
    }

    #[tokio::test]
    async fn an_update_within_the_boot_of_0_1_does_not_publish_ready_again() {
        for (boot, first_in_boot, generation) in [(boot_id(), false, 7), (uuid().as_str().to_owned(), true, 8)] {
            let base = directory();
            std::fs::write(base.join("runtime-state.json"), r#"{"automations": [], "tasks": []}"#).unwrap();
            std::fs::create_dir_all(base.join("execution-guards/run")).unwrap();
            std::fs::create_dir_all(base.join("artifacts/stdout")).unwrap();
            std::fs::write(
                base.join("runtime-live.json"),
                json!({"boot_id": boot, "host_generation": 7, "pid": 1}).to_string(),
            )
            .unwrap();
            std::fs::write(
                base.join("runtime-owner.json"),
                json!({"schema_version": 1, "host_generation": 7}).to_string(),
            )
            .unwrap();
            let automations = open(&base);
            assert_eq!(automations.first_in_boot, first_in_boot);
            assert_eq!(automations.host_generation(), generation);
            for legacy in
                ["runtime-state.json", "runtime-live.json", "runtime-owner.json", "execution-guards", "artifacts"]
            {
                assert!(!base.join(legacy).exists(), "{legacy} is left");
            }
            drop(automations);
            assert!(!open(&base).first_in_boot);
        }
    }

    #[tokio::test]
    async fn a_corrupt_0_1_record_keeps_the_legacy_files() {
        let base = directory();
        std::fs::write(base.join("runtime-state.json"), r#"{"automations": []}"#).unwrap();
        std::fs::write(base.join("runtime-live.json"), "{").unwrap();
        assert!(Automations::open(&base, tokio::runtime::Handle::current()).is_err());
        assert!(base.join("runtime-state.json").exists());
        assert!(!base.join(super::super::AUTOMATIONS_FILE).exists());
    }

    #[test]
    fn settling_keeps_the_newest_hundred_runs_of_the_automation() {
        let now = Utc::now();
        let mut store = Store::default();
        let id = uuid();
        store.automations.push(Record {
            automation: serde_json::from_value(json!({
                "automation_id": id, "name": "a", "enabled": true,
                "trigger": {"type": "interval", "every_ms": 60_000},
                "action": {"type": "delay", "duration_ms": 1},
                "state": {}, "revision": 1,
                "created_at": format_instant(now), "updated_at": format_instant(now),
            }))
            .unwrap(),
            next_due_at: None,
            deleted_at: None,
            active_execution_id: None,
            run_requested_at: None,
        });
        for minute in (1..=100).rev() {
            store.automation_executions.push(settled(id.as_str(), now - TimeDelta::minutes(minute)));
        }
        store.automation_executions.push(settled("other", now - TimeDelta::days(1)));
        let mut last = settled(id.as_str(), now);
        last.summary.state = AutomationExecutionState::Running;
        let last_id = last.summary.execution_id.as_str().to_owned();
        store.automation_executions.push(last);
        store.automations[0].active_execution_id = Some(last_id.clone());
        settle(&mut store, &last_id, Ok(()), &format_instant(now), false);
        let own = store
            .automation_executions
            .iter()
            .filter(|execution| execution.automation_id == id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(own.len(), 100);
        assert!(
            own.iter().all(|execution| execution.summary.triggered_at != format_instant(now - TimeDelta::minutes(100)))
        );
        assert_eq!(store.automation_executions.len(), 101);
        assert!(store.automations[0].active_execution_id.is_none());
    }

    #[test]
    fn settled_runs_keep_seven_days_and_the_newest_two_hundred() {
        let now = Utc::now();
        let mut store = Store::default();
        store.automation_executions.push(settled("a", now - TimeDelta::days(7)));
        store.automation_executions.push(settled("a", now - TimeDelta::days(6)));
        let mut running = settled("a", now - TimeDelta::days(30));
        running.summary.state = AutomationExecutionState::Running;
        running.summary.ended_at = None;
        store.automation_executions.push(running);
        for minute in 0..250 {
            let automation = if minute % 2 == 0 { "b" } else { "c" };
            store.automation_executions.push(settled(automation, now - TimeDelta::minutes(minute)));
        }
        prune_history(&mut store, now);
        let executions = &store.automation_executions;
        assert_eq!(executions.len(), 201);
        assert!(executions.iter().any(|execution| !terminal(execution.summary.state)));
        let oldest = executions.iter().filter_map(|execution| execution.summary.ended_at.as_deref()).min().unwrap();
        assert_eq!(oldest, format_instant(now - TimeDelta::minutes(199)));
    }
}
