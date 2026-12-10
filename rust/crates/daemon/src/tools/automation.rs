//! `automation`: definitions, their triggers and their runs. The definitions and the history of
//! their runs are held in memory and written whole to `automations.json`; each run is a task.

use super::{Tools, tasks::Control};
use chrono::{DateTime, LocalResult, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc};
use contract::{
    Automation, AutomationAction, AutomationCall, AutomationCompatibleCall, AutomationElementInput,
    AutomationExecutionState, AutomationExecutionSummary, AutomationSaveInput, AutomationTrigger,
    AutomationVisualCall, ConditionSource, ElementMatch, ElementOperation, ErrorCode, MotherTool,
    ScalarValue, VisualNode,
};
use domain::{
    AutomationSlot, DeleteDisposition, DomainError, evaluate_condition,
    require_runnable_automation_action,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_DEFINITIONS: usize = 256;
const MAX_HISTORY_PER_AUTOMATION: usize = 100;
const MAX_ACTIVE: usize = 320;
const RRULE_SEARCH_LIMIT: usize = 1_000_000;
/// The longest an execution runs.
const BUDGET: Duration = Duration::from_secs(3_600);
const CHILD_TASK_POLL: Duration = Duration::from_millis(100);
const ELEMENT_POLL: Duration = Duration::from_secs(1);
const ELEMENT_MAX_NODES: u32 = 5_000;
const FOCUS_SETTLE: Duration = Duration::from_millis(300);
pub(crate) const NETWORK_EVENT: &str = "network.default_changed";
const READY_EVENT: &str = "runtime.ready";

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

/// The default network as the last observation saw it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DefaultNetwork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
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

impl Automations {
    /// The table in `base`, imported once from 0.1's `runtime-state.json`; runs the previous
    /// daemon left unfinished are interrupted.
    pub(crate) fn open(base: &Path, reactor: tokio::runtime::Handle) -> Self {
        let path = base.join("automations.json");
        let read = |path: &Path| -> Option<Store> {
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        };
        let mut store = read(&path)
            .or_else(|| {
                let mut old = read(&base.join("runtime-state.json"))?;
                old.automations.retain(|record| record.deleted_at.is_none());
                Some(old)
            })
            .unwrap_or_default();
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap_or_default()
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
                Err(DomainError::new(
                    ErrorCode::IoError,
                    "the daemon ended while the run ran",
                )),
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
        automations.save(&lock(&automations.store));
        automations
    }

    fn save(&self, store: &Store) {
        let bytes = serde_json::to_vec(store).unwrap_or_default();
        if let Err(error) = super::write_atomically(&self.path, &bytes) {
            eprintln!("harnessgeekd: cannot write automations: {}", error.reason);
        }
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
        lock(&self.store)
            .automations
            .iter()
            .any(|record| record.run_requested_at.is_some())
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

    pub(super) fn call(&self, call: AutomationCall) -> Result<Value, DomainError> {
        let timestamp = now();
        let commit = parse_instant(&timestamp)?;
        let mut store = lock(&self.store);
        let result = match call {
            AutomationCall::List(input) => {
                if !(1..=500).contains(&input.limit) {
                    return Err(DomainError::invalid(
                        "Automation list limit is out of bounds",
                    ));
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
                        if let Some(last) = history(&store, automation.automation_id.as_str())
                            .into_iter()
                            .next()
                        {
                            summary["last_execution"] = json!(last);
                        }
                        summary
                    })
                    .collect::<Vec<_>>();
                automations.sort_by(|left, right| {
                    (
                        right["updated_at"].as_str(),
                        right["automation_id"].as_str(),
                    )
                        .cmp(&(left["updated_at"].as_str(), left["automation_id"].as_str()))
                });
                automations.truncate(input.limit as usize);
                return Ok(json!({"automations": automations}));
            }
            AutomationCall::Get(input) => {
                if !(1..=100).contains(&input.history_limit) {
                    return Err(DomainError::invalid(
                        "Automation history limit is out of bounds",
                    ));
                }
                let index = visible(&store, input.automation_id.as_str())?;
                let mut history = history(&store, input.automation_id.as_str());
                history.truncate(input.history_limit as usize);
                return Ok(
                    json!({"automation": store.automations[index].automation, "history": history}),
                );
            }
            AutomationCall::Save(AutomationSaveInput::Create(input)) => {
                require_runnable_automation_action(&input.action)?;
                if store.automations.len() >= MAX_DEFINITIONS {
                    return Err(DomainError::new(
                        ErrorCode::ResourceLimit,
                        "Automation definition capacity is full",
                    ));
                }
                let automation = Automation {
                    automation_id: contract::UuidV4::parse(
                        uuid::Uuid::new_v4().hyphenated().to_string(),
                    )
                    .map_err(|_| {
                        DomainError::new(ErrorCode::InternalError, "UUID generation failed")
                    })?,
                    name: input.name,
                    enabled: input.enabled,
                    trigger: input.trigger,
                    action: input.action,
                    state: BTreeMap::new(),
                    revision: 1,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                };
                AutomationSlot::new(automation.clone())?;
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
                let mut slot = slot(&store.automations[index])?;
                slot.update_definition(
                    input.expected_revision,
                    input.name,
                    input.enabled,
                    input.trigger,
                    input.action,
                    timestamp.clone(),
                )?;
                apply(&mut store.automations[index], &slot, commit)?
            }
            AutomationCall::SetEnabled(input) => {
                let index = visible(&store, input.automation_id.as_str())?;
                let mut slot = slot(&store.automations[index])?;
                slot.set_enabled(input.expected_revision, input.enabled, timestamp.clone())?;
                apply(&mut store.automations[index], &slot, commit)?
            }
            AutomationCall::Delete(input) => {
                let id = input.automation_id.as_str().to_owned();
                let index = visible(&store, &id)?;
                let mut slot = slot(&store.automations[index])?;
                match slot.delete(input.expected_revision, timestamp.clone())? {
                    DeleteDisposition::RemovedImmediately => {
                        store.automations.remove(index);
                        store
                            .automation_executions
                            .retain(|execution| execution.automation_id != id);
                    }
                    // A running automation goes once its run settles.
                    DeleteDisposition::Tombstoned => {
                        let record = &mut store.automations[index];
                        record.automation.revision = input.expected_revision + 1;
                        record.deleted_at = Some(timestamp.clone());
                        record.next_due_at = None;
                    }
                }
                json!({"automation_id": id, "deleted": true, "previous_revision": input.expected_revision})
            }
            AutomationCall::Run(input) => {
                let index = visible(&store, input.automation_id.as_str())?;
                let record = &mut store.automations[index];
                require_runnable_automation_action(&record.automation.action)?;
                if record.active_execution_id.is_some() || record.run_requested_at.is_some() {
                    return Err(DomainError::new(
                        ErrorCode::AlreadyExists,
                        "Automation is already running",
                    ));
                }
                record.run_requested_at = Some(timestamp.clone());
                json!({"automation_id": input.automation_id, "run_requested": true})
            }
        };
        self.save(&store);
        drop(store);
        self.changed.notify_one();
        Ok(result)
    }

    /// Admits requested runs and due time triggers at the current instant and returns the next
    /// due to arm, leaving out an expired due whose admission was refused.
    /// Time triggers wait while `timed` is false, as they do without a wake alarm.
    pub(crate) fn admit_due(&self, tools: &Arc<Tools>, timed: bool) -> Option<DateTime<Utc>> {
        let timestamp = now();
        let wall_now = parse_instant(&timestamp).unwrap_or_else(|_| Utc::now());
        let mut store = lock(&self.store);
        let mut admitted = Vec::new();
        let mut blocked = Vec::new();
        for index in 0..store.automations.len() {
            let record = &store.automations[index];
            if record.run_requested_at.is_some() {
                store.automations[index].run_requested_at = None;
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
            let next = next_due_after(&record.automation.trigger, due, wall_now)
                .ok()
                .flatten()
                .map(format_instant);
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
            .filter_map(|(index, record)| {
                armable(record).filter(|due| *due > wall_now || !blocked.contains(&index))
            })
            .min();
        if !admitted.is_empty() {
            self.save(&store);
        }
        drop(store);
        admitted.into_iter().for_each(|run| start(tools, run));
        earliest
    }

    /// Admits every enabled automation of `event` whose `match` accepts `facts`.
    pub(crate) fn admit_event(
        &self,
        tools: &Arc<Tools>,
        event: &str,
        facts: &BTreeMap<String, ScalarValue>,
    ) {
        let timestamp = now();
        let mut store = lock(&self.store);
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
        if !admitted.is_empty() {
            self.save(&store);
        }
        drop(store);
        admitted.into_iter().for_each(|run| start(tools, run));
    }

    /// `runtime.ready` once per boot.
    pub(crate) fn publish_ready(&self, tools: &Arc<Tools>) {
        if self.first_in_boot {
            let generation = lock(&self.store).host_generation;
            let facts = BTreeMap::from([
                (
                    "host".to_owned(),
                    ScalarValue::String("magisk_backend".to_owned()),
                ),
                (
                    "host_generation".to_owned(),
                    ScalarValue::Integer(generation as i64),
                ),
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
            self.save(&store);
            changed
        };
        if changed {
            let facts = [
                ("network_id", observed.network_id),
                ("transport", observed.transport),
            ]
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
    ) -> Result<(), DomainError> {
        let mut store = lock(&self.store);
        let record = store
            .automations
            .iter_mut()
            .find(|record| record.automation.automation_id.as_str() == automation_id)
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Automation not found"))?;
        if record.active_execution_id.as_deref() != Some(execution_id) {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "execution does not own this Automation state",
            ));
        }
        if key.is_empty() || key.len() > 64 || key.contains('\0') {
            return Err(DomainError::invalid(
                "Automation state key is out of bounds",
            ));
        }
        if matches!(value, ScalarValue::String(text) if text.len() > 4_096) {
            return Err(DomainError::invalid(
                "Automation state value is out of bounds",
            ));
        }
        let state = &mut record.automation.state;
        if !state.contains_key(key) && state.len() >= 64 {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "Automation state capacity is full",
            ));
        }
        state.insert(key.to_owned(), value.clone());
        self.save(&store);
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
        self.save(&store);
        state
    }

    fn finished(&self, execution_id: &str, outcome: &Result<(), DomainError>) {
        let mut store = lock(&self.store);
        settle(&mut store, execution_id, outcome.clone(), &now(), false);
        self.save(&store);
        drop(store);
        self.changed.notify_one();
    }
}

fn terminal(state: AutomationExecutionState) -> bool {
    !matches!(
        state,
        AutomationExecutionState::Queued | AutomationExecutionState::Running
    )
}

/// Settles one run, releases its automation and keeps the history bounded; the last run of a
/// deleted automation takes its tombstone and history with it.
fn settle(
    store: &mut Store,
    execution_id: &str,
    outcome: Result<(), DomainError>,
    timestamp: &str,
    interrupted: bool,
) {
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
    summary.error_code = outcome
        .err()
        .map(|error| json!(error.code).as_str().unwrap_or_default().to_owned());
    let automation_id = execution.automation_id.clone();
    let Some(index) = store
        .automations
        .iter()
        .position(|record| record.automation.automation_id.as_str() == automation_id)
    else {
        return;
    };
    if store.automations[index].deleted_at.is_some() {
        store.automations.remove(index);
        store
            .automation_executions
            .retain(|execution| execution.automation_id != automation_id);
        return;
    }
    store.automations[index].active_execution_id = None;
    let mut own = store
        .automation_executions
        .iter()
        .filter(|execution| {
            execution.automation_id == automation_id && terminal(execution.summary.state)
        })
        .map(|execution| {
            (
                execution.summary.triggered_at.clone(),
                execution.summary.execution_id.as_str().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    own.sort();
    let excess = own.len().saturating_sub(MAX_HISTORY_PER_AUTOMATION);
    let removed = own
        .into_iter()
        .take(excess)
        .map(|(_, id)| id)
        .collect::<Vec<_>>();
    store
        .automation_executions
        .retain(|execution| !removed.contains(&execution.summary.execution_id.as_str().to_owned()));
}

/// Makes a queued run the automation's one active run.
fn create(
    store: &mut Store,
    index: usize,
    triggered_at: String,
    facts: BTreeMap<String, ScalarValue>,
) -> Result<Admitted, DomainError> {
    let automation = store.automations[index].automation.clone();
    require_runnable_automation_action(&automation.action)?;
    if store
        .automation_executions
        .iter()
        .filter(|execution| !terminal(execution.summary.state))
        .count()
        >= MAX_ACTIVE
    {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "Automation admission capacity is full",
        ));
    }
    let id = || {
        contract::UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "UUID generation failed"))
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
    tools.tasks.start_as(task_id, MotherTool::Automation, "execution", move |_, control, _| {
        let Some(mut state) = runner.automations.started(&run.execution_id) else {
            return Err(DomainError::new(ErrorCode::NotFound, "AutomationExecution not found"));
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
        outcome.map(|()| json!({"automation_id": run.automation_id, "execution_id": run.execution_id, "completed": true}))
    });
}

/// One running execution walking its action tree.
struct Run<'a> {
    tools: &'a Arc<Tools>,
    control: &'a Arc<Control>,
    automation_id: &'a str,
    execution_id: &'a str,
    started: Instant,
    screen: Option<Arc<crate::screen::ScreenPermit>>,
}

fn cancelled() -> DomainError {
    DomainError::new(ErrorCode::Cancelled, "AutomationExecution was cancelled")
}

impl Run<'_> {
    fn remaining(&self) -> Duration {
        BUDGET.saturating_sub(self.started.elapsed())
    }

    /// Ends the run on cancellation or once its budget is spent.
    fn checkpoint(&self) -> Result<(), DomainError> {
        if self.control.cancelled() {
            return Err(cancelled());
        }
        if self.remaining().is_zero() {
            return Err(DomainError::new(
                ErrorCode::Timeout,
                "Automation execution budget expired",
            ));
        }
        Ok(())
    }

    fn sleep(&self, duration: Duration) -> Result<(), DomainError> {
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
    ) -> Result<(), DomainError> {
        self.checkpoint()?;
        match action {
            AutomationAction::LegacyVisual { .. } => require_runnable_automation_action(action),
            AutomationAction::Call { call, on_failure } => {
                let (failure, exit_code) = match self.call(call) {
                    Ok((failure, exit_code)) => (
                        failure
                            .map(|code| DomainError::new(code, "Automation Call did not succeed")),
                        exit_code,
                    ),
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
                (self.tools.start_agent)(agent, prompt)?;
                *result = facts(None, None);
                self.checkpoint()
            }
            AutomationAction::Sequence { children } => children
                .iter()
                .try_for_each(|child| self.visit(child, state, trigger, result)),
            AutomationAction::Conditional {
                condition,
                then,
                else_action,
            } => {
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
            AutomationAction::Repeat {
                count,
                action,
                delay_ms,
            } => {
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
                self.tools.automations.set_state(
                    self.automation_id,
                    self.execution_id,
                    key,
                    value,
                )?;
                state.insert(key.clone(), value.clone());
                Ok(())
            }
        }
    }

    fn delay(&self, duration_ms: u64) -> Result<(), DomainError> {
        let duration = Duration::from_millis(duration_ms);
        let over = duration > self.remaining();
        self.sleep(duration)?;
        if over {
            return Err(DomainError::new(
                ErrorCode::Timeout,
                "Automation execution budget expired",
            ));
        }
        Ok(())
    }

    /// One saved call through the ordinary tool path; a call that starts a task is awaited. Its
    /// failure code when it answered without succeeding, and a command's exit code.
    fn call(
        &mut self,
        call: &AutomationCompatibleCall,
    ) -> Result<(Option<ErrorCode>, Option<i32>), DomainError> {
        let lease_id = if matches!(call, AutomationCompatibleCall::Visual { .. }) {
            if self.screen.is_none() {
                self.screen = Some(self.hold_screen()?);
            }
            self.screen.as_ref().map(|screen| json!(screen.id()))
        } else {
            None
        };
        if let AutomationCompatibleCall::Visual {
            call: AutomationVisualCall::Element(input),
        } = call
        {
            return self
                .element(input, lease_id.unwrap_or_default())
                .map(|()| (None, None));
        }
        let mut payload = serde_json::to_value(call).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "Automation Call encoding failed")
        })?;
        if let Some(args) = payload
            .as_object_mut()
            .and_then(|object| object.remove("args"))
        {
            payload["input"] = args;
        }
        if let Some(lease_id) = lease_id
            && payload["action"] == "interact"
        {
            payload["input"]["lease_id"] = lease_id;
        }
        let mut result = self.submit(payload)?;
        if let Some(task_id) = result["task_id"].as_str().map(str::to_owned) {
            result = self.await_task(&task_id)?;
        }
        if result.get("execution_class").is_some() && result.get("requested_run_as").is_some() {
            let failure = (result["state"] == "failed").then(|| {
                if result["failure_code"] == "TIMEOUT" {
                    ErrorCode::Timeout
                } else {
                    ErrorCode::ExecutionFailed
                }
            });
            return Ok((
                failure,
                result["exit_code"].as_i64().map(|code| code as i32),
            ));
        }
        Ok((None, None))
    }

    fn submit(&self, payload: Value) -> Result<Value, DomainError> {
        let request = contract::PublicRequest {
            protocol_version: contract::ProtocolVersion,
            request_id: contract::UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
                .map_err(|_| {
                    DomainError::new(ErrorCode::InternalError, "UUID generation failed")
                })?,
            payload: serde_json::from_value(payload).map_err(|_| {
                DomainError::new(ErrorCode::InternalError, "Automation Call encoding failed")
            })?,
        };
        let operation = String::new();
        match self
            .tools
            .call(request.request_id.clone(), &operation, &request.payload)
        {
            contract::PublicResponse::Success { result, .. } => Ok(result),
            contract::PublicResponse::Error { error, .. } => Err(DomainError {
                peer_reason: error.details.as_ref().and_then(|details| {
                    match details.get("reason") {
                        Some(contract::ErrorDetailValue::String(reason)) => Some(reason.clone()),
                        _ => None,
                    }
                }),
                ..DomainError::new(error.code, "Automation Call failed")
            }),
        }
    }

    /// Waits for a task the run started; stopping the run cancels it first.
    fn await_task(&self, task_id: &str) -> Result<Value, DomainError> {
        loop {
            let task = self
                .tools
                .tasks
                .get(task_id)
                .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
            match task["state"].as_str() {
                Some("completed") => return Ok(task["result"].clone()),
                Some("failed") if task.get("result").is_some() => return Ok(task["result"].clone()),
                Some("failed" | "cancelled" | "interrupted") => {
                    let code = serde_json::from_value(task["error"]["code"].clone())
                        .unwrap_or(ErrorCode::ExecutionFailed);
                    return Err(DomainError::new(
                        code,
                        "Automation child Task did not complete",
                    ));
                }
                _ => {}
            }
            if let Err(stop) = self.checkpoint() {
                self.tools.tasks.cancel(task_id);
                return Err(stop);
            }
            self.sleep(CHILD_TASK_POLL.min(self.remaining()))?;
        }
    }

    /// Waits for the screen until the run is cancelled or out of budget.
    fn hold_screen(&self) -> Result<Arc<crate::screen::ScreenPermit>, DomainError> {
        let permit = self.tools.automations.reactor.block_on(async {
            tokio::select! {
                biased;
                () = self.control.wait_cancelled() => Err(cancelled()),
                held = tokio::time::timeout(self.remaining(), self.tools.screen.input.hold()) => {
                    held.map_err(|_| DomainError::new(
                        ErrorCode::Timeout, "automation timed out waiting for the screen",
                    ))?
                }
            }
        })?;
        self.checkpoint()?;
        Ok(permit)
    }

    /// Observes until a node matches, then acts on it through that same observation.
    fn element(&mut self, input: &AutomationElementInput, lease_id: Value) -> Result<(), DomainError> {
        let deadline = Instant::now() + Duration::from_millis(input.wait_ms);
        // A screen that cannot be read yet is waited out like an element that is not there yet.
        let mut absent = DomainError::new(ErrorCode::NotFound, "no element matches");
        let mut first = true;
        loop {
            self.checkpoint()?;
            if !first && Instant::now() >= deadline {
                return Err(absent);
            }
            first = false;
            let observed = self.submit(json!({
                "tool": "visual",
                "action": "observe",
                "input": {"include_image": false, "include_nodes": true, "max_nodes": ELEMENT_MAX_NODES},
            }));
            match observed {
                Ok(observation) if observation.get("nodes").is_some() => {
                    if let Some(interactions) = interactions(&observation, input) {
                        for (index, interaction) in interactions.into_iter().enumerate() {
                            if index > 0 {
                                // The editor a press focused takes a moment to accept text.
                                self.sleep(FOCUS_SETTLE)?;
                            }
                            if input.wait_ms > 0 && Instant::now() >= deadline {
                                return Err(DomainError::new(
                                    ErrorCode::Timeout,
                                    "element interaction exceeded wait_ms",
                                ));
                            }
                            let mut interaction = interaction;
                            interaction["lease_id"] = lease_id.clone();
                            self.submit(json!({"tool": "visual", "action": "interact", "input": interaction}))?;
                        }
                        return Ok(());
                    }
                }
                Ok(_) => {
                    absent = DomainError::new(
                        ErrorCode::CapabilityUnavailable,
                        "screen nodes are unavailable",
                    )
                }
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

fn facts(failure: Option<&DomainError>, exit_code: Option<i32>) -> BTreeMap<String, ScalarValue> {
    let mut facts = BTreeMap::from([(
        "succeeded".to_owned(),
        ScalarValue::Boolean(failure.is_none()),
    )]);
    if let Some(error) = failure {
        facts.insert(
            "error_code".to_owned(),
            ScalarValue::String(json!(error.code).as_str().unwrap_or_default().to_owned()),
        );
    }
    if let Some(exit_code) = exit_code {
        facts.insert(
            "exit_code".to_owned(),
            ScalarValue::Integer(i64::from(exit_code)),
        );
    }
    facts
}

/// The interactions an element step performs on the first matching, enabled node of one
/// observation at its centre; text then goes to the editor that press focused.
fn interactions(observation: &Value, input: &AutomationElementInput) -> Option<Vec<Value>> {
    if observation["interact"]["coordinate"] != true {
        return None;
    }
    let nodes: Vec<VisualNode> = serde_json::from_value(observation["nodes"].clone()).ok()?;
    let node = nodes.iter().find(|node| {
        node.enabled != Some(false)
            && node.bounds.right > node.bounds.left
            && node.bounds.bottom > node.bounds.top
            && matches(node, input.by, &input.value)
    })?;
    let point = |low: i32, high: i32, size: &Value| {
        u32::try_from(low + (high - low) / 2)
            .unwrap_or(0)
            .min(size.as_u64().unwrap_or(1).saturating_sub(1) as u32)
    };
    let x = point(
        node.bounds.left,
        node.bounds.right,
        &observation["display"]["width"],
    );
    let y = point(
        node.bounds.top,
        node.bounds.bottom,
        &observation["display"]["height"],
    );
    let observation_id = &observation["observation_id"];
    Some(match input.operation {
        ElementOperation::Text => vec![
            json!({"operation": "tap", "observation_id": observation_id, "x": x, "y": y}),
            json!({"operation": "text", "text": input.text.clone().unwrap_or_default()}),
        ],
        ElementOperation::LongPress => vec![
            json!({"operation": "long_press", "observation_id": observation_id, "x": x, "y": y}),
        ],
        ElementOperation::Tap => {
            vec![json!({"operation": "tap", "observation_id": observation_id, "x": x, "y": y})]
        }
    })
}

fn matches(node: &VisualNode, by: ElementMatch, value: &str) -> bool {
    let value = value.trim();
    match by {
        ElementMatch::Text => node
            .text
            .as_deref()
            .is_some_and(|text| text.trim() == value),
        ElementMatch::TextContains => [node.text.as_deref(), node.content_description.as_deref()]
            .into_iter()
            .flatten()
            .any(|text| text.contains(value)),
        ElementMatch::Description => node
            .content_description
            .as_deref()
            .is_some_and(|text| text.trim() == value),
        ElementMatch::ResourceId => node.resource_id.as_deref().is_some_and(|id| {
            id == value
                || id
                    .rsplit_once(":id/")
                    .is_some_and(|(_, name)| name == value)
        }),
    }
}

fn visible(store: &Store, automation_id: &str) -> Result<usize, DomainError> {
    store
        .automations
        .iter()
        .position(|record| {
            record.deleted_at.is_none() && record.automation.automation_id.as_str() == automation_id
        })
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Automation not found"))
}

/// The domain slot of a visible record, active run included, which owns revision and deletion.
fn slot(record: &Record) -> Result<AutomationSlot, DomainError> {
    let mut slot = AutomationSlot::new(record.automation.clone())?;
    if let Some(execution_id) = &record.active_execution_id {
        let id = |value: &str| {
            contract::UuidV4::parse(value.to_owned())
                .map_err(|_| DomainError::new(ErrorCode::IoError, "stored execution id is invalid"))
        };
        slot.admit(id(execution_id)?, id(execution_id)?)?;
    }
    Ok(slot)
}

fn apply(
    record: &mut Record,
    slot: &AutomationSlot,
    commit: DateTime<Utc>,
) -> Result<Value, DomainError> {
    let updated = slot
        .visible()
        .cloned()
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Automation not found"))?;
    record.next_due_at = scheduled_due(&updated, Some(record), commit)?;
    record.automation = updated.clone();
    Ok(json!(updated))
}

/// The due a committed definition carries: kept while an enabled automation keeps its trigger,
/// computed again otherwise, none when disabled.
fn scheduled_due(
    updated: &Automation,
    previous: Option<&Record>,
    commit: DateTime<Utc>,
) -> Result<Option<String>, DomainError> {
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
                return Err(DomainError::invalid(
                    "Automation at instant is not after the commit instant",
                ));
            }
            Some(at)
        }
        AutomationTrigger::Interval { every_ms } => Some(add_millis(commit, *every_ms)?),
        AutomationTrigger::Rrule { rrule, timezone } => {
            Some(occurrence_after(rrule, timezone, commit)?.ok_or_else(|| {
                DomainError::invalid("Automation RRULE has no occurrence after the commit instant")
            })?)
        }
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
) -> Result<Option<DateTime<Utc>>, DomainError> {
    match trigger {
        AutomationTrigger::At { .. } | AutomationTrigger::Event { .. } => Ok(None),
        AutomationTrigger::Interval { every_ms } => {
            let every = i64::try_from(*every_ms)
                .map_err(|_| DomainError::invalid("Automation interval is out of bounds"))?;
            let elapsed = (now - due).num_milliseconds();
            let steps = if elapsed < 0 { 1 } else { elapsed / every + 1 };
            steps
                .checked_mul(every)
                .and_then(TimeDelta::try_milliseconds)
                .and_then(|delta| due.checked_add_signed(delta))
                .map(Some)
                .ok_or_else(|| DomainError::invalid("Automation due arithmetic overflow"))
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
        (&right.triggered_at, right.execution_id.as_str())
            .cmp(&(&left.triggered_at, left.execution_id.as_str()))
    });
    summaries
}

/// The first occurrence after `instant` of an RRULE given as a local `DTSTART` line and an
/// `RRULE` line in an IANA time zone.
fn occurrence_after(
    rrule: &str,
    timezone: &str,
    instant: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let invalid = || DomainError::invalid("Automation RRULE is invalid");
    let zone = chrono_tz::Tz::from_str(timezone)
        .map_err(|_| DomainError::invalid("Automation timezone is not an IANA zone"))?;
    let normalized = rrule.replace("\r\n", "\n");
    let [dtstart, rule] = normalized.split('\n').collect::<Vec<_>>()[..] else {
        return Err(invalid());
    };
    let local = dtstart.strip_prefix("DTSTART:").ok_or_else(invalid)?;
    let rule = rule.strip_prefix("RRULE:").ok_or_else(invalid)?;
    let well_formed = local.len() == 15
        && local.bytes().enumerate().all(|(index, byte)| {
            if index == 8 {
                byte == b'T'
            } else {
                byte.is_ascii_digit()
            }
        });
    if !well_formed || rule.is_empty() || rule.contains('\r') {
        return Err(invalid());
    }
    let naive = NaiveDateTime::parse_from_str(local, "%Y%m%dT%H%M%S").map_err(|_| invalid())?;
    if matches!(zone.from_local_datetime(&naive), LocalResult::None) {
        return Err(DomainError::invalid(
            "Automation RRULE DTSTART does not exist in its timezone",
        ));
    }
    let set = format!("DTSTART;TZID={}:{local}\nRRULE:{rule}", zone.name())
        .parse::<rrule::RRuleSet>()
        .map_err(|_| invalid())?
        .limit();
    Ok((&set)
        .into_iter()
        .take(RRULE_SEARCH_LIMIT)
        .map(|occurrence| occurrence.with_timezone(&Utc))
        .find(|occurrence| *occurrence > instant))
}

fn parse_instant(value: &str) -> Result<DateTime<Utc>, DomainError> {
    DateTime::parse_from_rfc3339(value)
        .map(|instant| instant.with_timezone(&Utc))
        .map_err(|_| DomainError::invalid("Automation instant is not RFC3339"))
}

fn add_millis(instant: DateTime<Utc>, millis: u64) -> Result<DateTime<Utc>, DomainError> {
    i64::try_from(millis)
        .ok()
        .and_then(TimeDelta::try_milliseconds)
        .and_then(|delta| instant.checked_add_signed(delta))
        .ok_or_else(|| DomainError::invalid("Automation due arithmetic overflow"))
}

pub(crate) fn format_instant(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now() -> String {
    format_instant(Utc::now())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Admits runs as their triggers come: on every change to the table, at each alarm the
/// supervisor delivers and on each default-network change, which is watched only while an
/// enabled automation waits for one.
pub(crate) struct Scheduler {
    tools: Arc<Tools>,
    wake: Option<crate::automation_wake::SupervisorAlarmWake>,
    helper: crate::android::HelperPort,
    armed: Option<Option<i64>>,
    watch: Option<crate::network::RouteWatch>,
    watch_failed: bool,
}

impl Scheduler {
    pub(crate) fn new(
        tools: Arc<Tools>,
        wake: Option<crate::automation_wake::SupervisorAlarmWake>,
        helper: crate::android::HelperPort,
    ) -> Self {
        Self {
            tools,
            wake,
            helper,
            armed: None,
            watch: None,
            watch_failed: false,
        }
    }

    /// One pass: admits what is due, arms the next due and keeps the network watch as needed.
    pub(crate) fn pass(&mut self) {
        let closing = lock(&self.tools.automations.closing);
        if *closing {
            return;
        }
        let next = self
            .tools
            .automations
            .admit_due(&self.tools, self.wake.is_some())
            .map(|due| due.timestamp_millis().max(1));
        if let Some(wake) = &self.wake
            && self.armed != Some(next)
        {
            self.armed = match wake.project(next) {
                Ok(()) => Some(next),
                Err(error) => {
                    eprintln!(
                        "harnessgeekd: cannot arm the automation alarm: {}",
                        error.reason
                    );
                    None
                }
            };
        }
        drop(closing);
        let required = self.tools.automations.requires_network();
        self.watch_failed = false;
        if !required {
            self.watch = None;
        } else if self.watch.is_none() {
            let tools = Arc::clone(&self.tools);
            let sink = move |observed: runtime::NetworkDefaultChangedEvent| {
                let facts = [&observed.network_id, &observed.transport];
                if facts.iter().any(|fact| {
                    fact.as_ref()
                        .is_some_and(|fact| fact.is_empty() || fact.len() > 128)
                }) {
                    eprintln!("harnessgeekd: a default-network fact is out of bounds");
                    return;
                }
                tools.automations.observe_network(
                    &tools,
                    DefaultNetwork {
                        network_id: observed.network_id,
                        transport: observed.transport,
                    },
                );
            };
            match crate::network::watch_default_network(self.helper.clone(), sink) {
                Ok(watch) => self.watch = Some(watch),
                Err(error) => {
                    eprintln!(
                        "harnessgeekd: cannot watch the default network: {}",
                        error.reason
                    );
                    self.watch_failed = true;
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
                () = tokio::time::sleep(Duration::from_secs(30)), if self.watch_failed => false,
            };
            if alarm {
                // A fired alarm is armed again even when the next due is the same.
                self.armed = None;
            }
            self.pass();
        }
    }
}
