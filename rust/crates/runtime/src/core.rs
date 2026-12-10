use crate::{
    AdmittedExecution, ArtifactPort, AutomationClock, CapabilityPort, CapabilitySnapshot,
    ExecutionOutcome, ExecutionPayload, ExecutionPort, ExecutorRecord, HostControlPort,
    NetworkDefaultChangedEvent, NetworkDefaultEventPlane, NetworkDefaultEventSource,
    NetworkDefaultSourceRegistration, NetworkDefaultSubscription, NetworkEventDelivery,
    PersistencePort, RESERVE_FLOOR_BYTES, RETAINED_MUTATION_RECORD_BYTES,
    RETAINED_RESULT_LIMIT_BYTES, RecoveryProof, RetainedMutationRecord, RuntimeState,
    STORE_LIMIT_BYTES, SYNCHRONOUS_RECORD_BYTES, SynchronousExecutionRecord,
    SynchronousExecutionState, TASK_RECORD_BYTES, TaskOrigin, TaskRecord,
};
use chrono::DateTime;
use contract::{
    ErrorCode, ErrorDetailValue, MotherTool, PublicError, RequestId, RuntimeReadiness,
    TaskControlCall, TaskId, TaskListResult, TaskSnapshot, TaskState, TaskSummary, UuidV4,
};
use domain::{
    DedupDecision, DomainError, ExecutorRequest, MAX_QUEUED_TASKS, MAX_RUNNING_TASKS, TaskEvent,
    TaskLifecycle, derive_capabilities,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Mutex, Notify, OwnedMutexGuard, Semaphore, watch};

/// The reason of a canonical commit the store refused for I/O; the settlement retry keys on it.
pub(crate) const STORE_WRITE_FAILED: &str = "canonical store write failed";
const STORE_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_millis(500);
const STORE_RETRY_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
const SYNCHRONOUS_CANCEL_DETACH_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

const MAX_TERMINAL_HISTORY: usize = 200;
const HISTORY_RETENTION_MS: u64 = 7 * 86_400_000;

#[derive(Clone, Debug)]
pub struct TaskAdmission {
    pub request_id: RequestId,
    pub payload_sha256: String,
    pub task_id: TaskId,
    pub execution_id: UuidV4,
    pub tool: MotherTool,
    pub action: String,
    pub route: ExecutorRequest,
    pub payload: ExecutionPayload,
    pub created_at: String,
    pub settlement_bound_bytes: u64,
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TaskAdmissionResult {
    Admitted(TaskSnapshot),
    Replay(TaskSnapshot),
}

#[derive(Clone, Debug)]
pub struct SynchronousAdmission {
    pub request_id: RequestId,
    pub payload_sha256: String,
    pub execution_id: UuidV4,
    pub operation: String,
    pub route: ExecutorRequest,
    pub payload: ExecutionPayload,
    pub settlement_bound_bytes: u64,
    pub now_ms: u64,
}

struct SynchronousWaiter {
    notify: watch::Sender<()>,
    cancel: watch::Sender<Option<SynchronousCancellation>>,
}

struct SynchronousCancellation {
    // The cancelled automation releases its own permit before the executor may be done.
    _screen: Option<crate::visual::ScreenPermit>,
}

pub struct RuntimeCore<P, A, E, C, H> {
    persistence: Arc<P>,
    artifacts: Arc<A>,
    executions: Arc<E>,
    capabilities: Arc<C>,
    host_control: Arc<H>,
    mutation: Arc<Mutex<()>>,
    leaf_permits: Arc<Semaphore>,
    screen_queue: Option<crate::visual::ScreenQueue>,
    synchronous_waiters: Arc<StdMutex<BTreeMap<String, SynchronousWaiter>>>,
    network_events: NetworkDefaultEventPlane,
    network_event_source: Arc<StdMutex<Option<Arc<dyn NetworkDefaultEventSource>>>>,
    automation_cancellations: Arc<StdMutex<BTreeMap<String, Arc<crate::AutomationCancellation>>>>,
    canonical_changes: Arc<Notify>,
    // Projection of the last committed state in this Runtime instance, for lifecycle logging.
    activity_reasons: watch::Sender<Vec<&'static str>>,
    /// The last canonical write failed and none has succeeded since.
    store_failed: Arc<AtomicBool>,
}

impl<P, A, E, C, H> Clone for RuntimeCore<P, A, E, C, H> {
    fn clone(&self) -> Self {
        Self {
            persistence: Arc::clone(&self.persistence),
            artifacts: Arc::clone(&self.artifacts),
            executions: Arc::clone(&self.executions),
            capabilities: Arc::clone(&self.capabilities),
            host_control: Arc::clone(&self.host_control),
            mutation: Arc::clone(&self.mutation),
            leaf_permits: Arc::clone(&self.leaf_permits),
            screen_queue: self.screen_queue.clone(),
            synchronous_waiters: Arc::clone(&self.synchronous_waiters),
            network_events: self.network_events.clone(),
            network_event_source: Arc::clone(&self.network_event_source),
            automation_cancellations: Arc::clone(&self.automation_cancellations),
            canonical_changes: Arc::clone(&self.canonical_changes),
            activity_reasons: self.activity_reasons.clone(),
            store_failed: Arc::clone(&self.store_failed),
        }
    }
}

impl<P, A, E, C, H> RuntimeCore<P, A, E, C, H>
where
    P: PersistencePort + 'static,
    A: ArtifactPort + 'static,
    E: ExecutionPort + 'static,
    C: CapabilityPort + 'static,
    H: HostControlPort + 'static,
{
    pub fn with_screen_queue(mut self, queue: crate::visual::ScreenQueue) -> Self {
        self.screen_queue = Some(queue);
        self
    }

    pub(crate) fn start_automation_agent(
        &self,
        agent: &str,
        prompt: &str,
    ) -> Result<(), DomainError> {
        self.host_control.start_automation_agent(agent, prompt)
    }

    pub async fn acquire_screen(&self) -> Result<Option<crate::visual::ScreenPermit>, DomainError> {
        match &self.screen_queue {
            Some(queue) => queue.acquire().await.map(Some),
            None => Ok(None),
        }
    }

    pub fn new(
        persistence: P,
        artifacts: A,
        executions: E,
        capabilities: C,
        host_control: H,
    ) -> Self {
        Self {
            persistence: Arc::new(persistence),
            artifacts: Arc::new(artifacts),
            executions: Arc::new(executions),
            capabilities: Arc::new(capabilities),
            host_control: Arc::new(host_control),
            mutation: Arc::new(Mutex::new(())),
            leaf_permits: Arc::new(Semaphore::new(MAX_RUNNING_TASKS as usize)),
            screen_queue: None,
            synchronous_waiters: Arc::new(StdMutex::new(BTreeMap::new())),
            network_events: NetworkDefaultEventPlane::new(),
            network_event_source: Arc::new(StdMutex::new(None)),
            automation_cancellations: Arc::new(StdMutex::new(BTreeMap::new())),
            canonical_changes: Arc::new(Notify::new()),
            activity_reasons: watch::Sender::new(Vec::new()),
            store_failed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Writes the current canonical state unchanged once the last write failed, proving the store
    /// takes writes again; the successful commit lets the host restore readiness. A host loop
    /// calls it, and a failed probe is that loop's failed pass.
    pub async fn recover_store(&self) -> Result<(), DomainError> {
        if !self.store_failed.load(Ordering::Acquire) {
            return Ok(());
        }
        let (_, now_ms) = crate::BoottimeClock.wall()?;
        self.state_transition(now_ms, |_, _| Ok(((), true))).await
    }

    /// Repeats a settlement whose outcome is known until the store takes it. Only a failed
    /// canonical write is repeated; any other error is the settlement's own answer. It ends with
    /// this instance, whose successor's recovery then settles what is left.
    pub(crate) async fn until_stored<T, F, Fut>(&self, mut attempt: F) -> Result<T, DomainError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, DomainError>>,
    {
        let mut delay = STORE_RETRY_INITIAL;
        loop {
            match attempt().await {
                Err(error)
                    if error.code == ErrorCode::IoError && error.reason == STORE_WRITE_FAILED =>
                {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(STORE_RETRY_LIMIT);
                }
                answer => return answer,
            }
        }
    }

    /// The coalescing signal raised after every committed canonical state change, and by a host
    /// whose readiness changed without a commit. Its single consumer, the Automation scheduler,
    /// re-reads due eligibility on it (S-LIFE-003), so no consumer polls the store.
    pub fn canonical_changes(&self) -> Arc<Notify> {
        Arc::clone(&self.canonical_changes)
    }

    /// Registers the in-memory wake-up of one running AutomationExecution. The durable Task
    /// cancel request remains the truth; the registration only lets the execution observe it.
    pub(crate) fn register_automation_cancellation(
        &self,
        execution_id: &UuidV4,
    ) -> Result<Arc<crate::AutomationCancellation>, DomainError> {
        let mut registry = self.automation_cancellations.lock().map_err(|_| {
            DomainError::new(
                ErrorCode::InternalError,
                "Automation cancellation registry lock failed",
            )
        })?;
        Ok(Arc::clone(
            registry
                .entry(execution_id.as_str().to_owned())
                .or_default(),
        ))
    }

    pub(crate) fn release_automation_cancellation(&self, execution_id: &UuidV4) {
        if let Ok(mut registry) = self.automation_cancellations.lock() {
            registry.remove(execution_id.as_str());
        }
    }

    fn request_automation_cancellation(&self, execution_id: &UuidV4) {
        if let Ok(registry) = self.automation_cancellations.lock()
            && let Some(cancellation) = registry.get(execution_id.as_str())
        {
            cancellation.request();
        }
    }

    pub fn with_network_default_event_source(
        mut self,
        source: Arc<dyn NetworkDefaultEventSource>,
    ) -> Self {
        self.network_event_source = Arc::new(StdMutex::new(Some(source)));
        self
    }

    pub fn replace_network_default_event_source(
        &self,
        source: Arc<dyn NetworkDefaultEventSource>,
    ) -> Result<(), DomainError> {
        *self.network_event_source.lock().map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "network source lock failed")
        })? = Some(Arc::clone(&source));
        if let Some(generation) = self.network_events.active_subscription_generation()? {
            self.network_events.replace_source(generation, source)?;
        }
        Ok(())
    }

    pub fn subscribe_network_default_events(
        &self,
    ) -> Result<NetworkDefaultSubscription, DomainError> {
        self.subscribe_network_observations(false)
    }

    pub(crate) fn subscribe_network_observations(
        &self,
        report_baseline: bool,
    ) -> Result<NetworkDefaultSubscription, DomainError> {
        let fence = self.capabilities.current()?.fence;
        let source = self
            .network_event_source
            .lock()
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "network source lock failed"))?
            .clone()
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::CapabilityUnavailable,
                    "network event source is unavailable",
                )
            })?;
        self.network_events
            .subscribe_observations(fence, source, report_baseline)
    }

    pub fn observe_network_default_event(
        &self,
        registration: NetworkDefaultSourceRegistration,
        event: NetworkDefaultChangedEvent,
    ) -> Result<NetworkEventDelivery, DomainError> {
        if self.capabilities.current()?.fence != registration.fence {
            return Ok(NetworkEventDelivery::IgnoredStale);
        }
        self.network_events.observe(registration, event)
    }

    pub fn network_default_event_plane(&self) -> &NetworkDefaultEventPlane {
        &self.network_events
    }

    pub fn artifact_port(&self) -> &A {
        self.artifacts.as_ref()
    }

    pub(crate) fn capability_snapshot(&self) -> Result<CapabilitySnapshot, DomainError> {
        self.capabilities.current()
    }

    pub fn capability_projection(&self) -> Result<contract::EffectiveCapabilities, DomainError> {
        let snapshot = self.capabilities.current()?;
        derive_capabilities(&snapshot.grants, snapshot.context)
    }

    pub async fn run_synchronous(
        &self,
        admission: SynchronousAdmission,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<serde_json::Value, PublicError> {
        let (execution, permit, mut wait_for_cancel) = loop {
            let wait_for_terminal;
            {
                let _guard = self.mutation.lock().await;
                let mut state = self
                    .persistence
                    .load()
                    .map_err(|error| domain_error(&error, &admission.operation))?;
                prune_expired_requests(&mut state, admission.now_ms);
                match state
                    .dedup
                    .decide_and_reserve(
                        admission.request_id.clone(),
                        admission.payload_sha256.clone(),
                        admission.now_ms,
                        false,
                    )
                    .map_err(|error| domain_error(&error, &admission.operation))?
                {
                    DedupDecision::Replay => {
                        let existing = state
                            .synchronous_executions
                            .iter()
                            .find(|record| record.request_id == admission.request_id)
                            .ok_or_else(|| {
                                public_error(ErrorCode::InternalError, &admission.operation, false)
                            })?;
                        if existing.state.is_terminal() {
                            return synchronous_result(existing);
                        }
                        let receiver = self
                            .synchronous_waiters
                            .lock()
                            .expect("synchronous waiter lock")
                            .get(admission.request_id.as_str())
                            .ok_or_else(|| {
                                public_error(ErrorCode::InternalError, &admission.operation, false)
                            })?
                            .notify
                            .subscribe();
                        wait_for_terminal = receiver;
                    }
                    DedupDecision::Admit => {
                        let permit =
                            Arc::clone(&self.leaf_permits)
                                .try_acquire_owned()
                                .map_err(|_| {
                                    public_error(
                                        ErrorCode::ResourceLimit,
                                        &admission.operation,
                                        false,
                                    )
                                })?;
                        let capability = self
                            .capabilities
                            .current()
                            .map_err(|error| domain_error(&error, &admission.operation))?;
                        require_ready(capability.context.readiness)
                            .map_err(|error| domain_error(&error, &admission.operation))?;
                        let executor = crate::resolve_execution(&capability, admission.route)
                            .map_err(|error| domain_error(&error, &admission.operation))?;
                        let reservation = admission.settlement_bound_bytes.max(RESERVE_FLOOR_BYTES);
                        let total = state
                            .total_committed_and_reserved()
                            .and_then(|value| value.checked_add(SYNCHRONOUS_RECORD_BYTES))
                            .and_then(|value| value.checked_add(reservation))
                            .ok_or_else(|| {
                                public_error(ErrorCode::ResourceLimit, &admission.operation, false)
                            })?;
                        if total > STORE_LIMIT_BYTES {
                            return Err(public_error(
                                ErrorCode::ResourceLimit,
                                &admission.operation,
                                false,
                            ));
                        }
                        let execution = AdmittedExecution {
                            execution_id: admission.execution_id.clone(),
                            task_id: None,
                            executor: ExecutorRecord::from(&executor),
                            payload: admission.payload.clone(),
                        };
                        state.used_bytes = state
                            .used_bytes
                            .checked_add(SYNCHRONOUS_RECORD_BYTES)
                            .ok_or_else(|| {
                            public_error(ErrorCode::ResourceLimit, &admission.operation, false)
                        })?;
                        state.reserved_bytes = state
                            .reserved_bytes
                            .checked_add(reservation)
                            .ok_or_else(|| {
                                public_error(ErrorCode::ResourceLimit, &admission.operation, false)
                            })?;
                        state
                            .synchronous_executions
                            .push(SynchronousExecutionRecord {
                                request_id: admission.request_id.clone(),
                                execution_id: admission.execution_id.clone(),
                                operation: admission.operation.clone(),
                                state: SynchronousExecutionState::Running,
                                ended_at: None,
                                executor: execution.executor.clone(),
                                route: admission.route,
                                payload: admission.payload.clone(),
                                result: None,
                                error: None,
                                reserved_bytes: reservation,
                                terminal_bytes: 0,
                            });
                        let (sender, _) = watch::channel(());
                        let (cancel_tx, cancel_rx) = watch::channel(None);
                        self.synchronous_waiters
                            .lock()
                            .expect("synchronous waiter lock")
                            .insert(
                                admission.request_id.as_str().to_owned(),
                                SynchronousWaiter {
                                    notify: sender,
                                    cancel: cancel_tx,
                                },
                            );
                        if let Err(error) = self.commit(state, admission.now_ms) {
                            self.synchronous_waiters
                                .lock()
                                .expect("synchronous waiter lock")
                                .remove(admission.request_id.as_str());
                            return Err(domain_error(&error, &admission.operation));
                        }
                        break (execution, permit, cancel_rx);
                    }
                    DedupDecision::BypassForTaskCancel => {
                        return Err(public_error(
                            ErrorCode::InternalError,
                            &admission.operation,
                            false,
                        ));
                    }
                }
            }
            let mut receiver = wait_for_terminal;
            let _ = receiver.changed().await;
        };

        let current_executor = self.capabilities.current().and_then(|current| {
            require_ready(current.context.readiness)?;
            crate::resolve_execution(&current, admission.route)
        });
        match current_executor {
            Ok(current) if ExecutorRecord::from(&current) == execution.executor => {}
            Ok(_) => {
                drop(permit);
                return self
                    .settle_synchronous(
                        &admission.request_id,
                        ExecutionOutcome::Failed {
                            error: public_error(
                                ErrorCode::StaleAuthority,
                                &admission.operation,
                                false,
                            ),
                            encoded_bytes: RESERVE_FLOOR_BYTES,
                        },
                        true,
                        ended_at,
                        terminal_at_ms,
                    )
                    .await;
            }
            Err(error) => {
                drop(permit);
                return self
                    .settle_synchronous(
                        &admission.request_id,
                        ExecutionOutcome::Failed {
                            error: domain_error(&error, &admission.operation),
                            encoded_bytes: RESERVE_FLOOR_BYTES,
                        },
                        true,
                        ended_at,
                        terminal_at_ms,
                    )
                    .await;
            }
        }
        let mut worker = tokio::spawn({
            let core = self.clone();
            let execution = execution.clone();
            let request_id = admission.request_id.clone();
            let operation = admission.operation.clone();
            let worker_cancel = wait_for_cancel.clone();
            async move {
                let completion = core.execute_synchronous(&execution, worker_cancel).await;
                drop(permit);
                core.finish_synchronous_execution(
                    &request_id,
                    &execution,
                    &operation,
                    completion,
                    ended_at,
                    terminal_at_ms,
                )
                .await
            }
        });
        tokio::select! {
            biased;
            joined = &mut worker => {
                return joined
                    .map_err(|_| public_error(ErrorCode::InternalError, &admission.operation, false))?;
            }
            _ = wait_for_cancel.wait_for(Option::is_some) => {}
        }
        match tokio::time::timeout(SYNCHRONOUS_CANCEL_DETACH_GRACE, &mut worker).await {
            Ok(joined) => joined
                .map_err(|_| public_error(ErrorCode::InternalError, &admission.operation, false))?,
            // The worker still owns the live record and the cleanup outcome.
            Err(_) => Err(public_error(ErrorCode::Cancelled, &admission.operation, false)),
        }
    }

    async fn execute_synchronous(
        &self,
        execution: &AdmittedExecution,
        mut cancel: watch::Receiver<Option<SynchronousCancellation>>,
    ) -> Result<crate::ExecutionCompletion, crate::ExecutionFailure> {
        if cancel.borrow().is_some() {
            return Err(crate::ExecutionFailure {
                error: DomainError::new(ErrorCode::Cancelled, "execution cancelled before start"),
                cleanup_verified: true,
            });
        }
        let mut running = self.executions.claim_and_start(execution.clone());
        tokio::select! {
            biased;
            _ = cancel.wait_for(Option::is_some) => {}
            completion = &mut running => return completion,
        }
        let mut request = self.executions.cancel(&execution.execution_id);
        let cancel_error = tokio::select! {
            biased;
            result = &mut request => result.err(),
            completion = &mut running => return completion,
        };
        if let Some(error) = cancel_error {
            eprintln!(
                "harnessgeek runtime: synchronous cancellation failed: {:?} {}",
                error.code, error.reason
            );
            if let Err(error) = self.host_control.cleanup_unverified(
                &crate::command::execution_fence(execution),
                &execution.execution_id,
            ) {
                eprintln!(
                    "harnessgeek runtime: cannot recover unverified cancellation: {:?} {}",
                    error.code, error.reason
                );
            }
        }
        running.await
    }

    async fn finish_synchronous_execution(
        &self,
        request_id: &RequestId,
        execution: &AdmittedExecution,
        operation: &str,
        completion: Result<crate::ExecutionCompletion, crate::ExecutionFailure>,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<serde_json::Value, PublicError> {
        match completion {
            Ok(completion)
                if completion.fence.runtime_epoch == execution.executor.fence.runtime_epoch
                    && completion.fence.host_generation
                        == execution.executor.fence.host_generation
                    && completion.fence.runtime_instance_id
                        == execution.executor.fence.runtime_instance_id
                    && completion.capability_generation
                        == execution.executor.capability_generation =>
            {
                self.settle_synchronous(
                    request_id,
                    completion.outcome,
                    completion.cleanup_verified,
                    ended_at,
                    terminal_at_ms,
                )
                .await
            }
            Ok(completion) => {
                self.settle_synchronous(
                    request_id,
                    completion.outcome,
                    false,
                    ended_at,
                    terminal_at_ms,
                )
                .await
            }
            Err(failure) => {
                log_failure(operation, &failure);
                self.settle_synchronous(
                    request_id,
                    ExecutionOutcome::Failed {
                        error: domain_error(&failure.error, operation),
                        encoded_bytes: RESERVE_FLOOR_BYTES,
                    },
                    failure.cleanup_verified,
                    ended_at,
                    terminal_at_ms,
                )
                .await
            }
        }
    }

    pub async fn admit_task(
        &self,
        admission: TaskAdmission,
    ) -> Result<TaskAdmissionResult, DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        prune_expired_requests(&mut state, admission.now_ms);
        match state.dedup.decide_and_reserve(
            admission.request_id.clone(),
            admission.payload_sha256,
            admission.now_ms,
            false,
        )? {
            DedupDecision::Replay => {
                let existing = state
                    .dedup
                    .task_id(&admission.request_id)
                    .and_then(|task_id| state.task(task_id))
                    .ok_or_else(|| {
                        DomainError::new(
                            ErrorCode::NotFound,
                            "the result of this retained Task request has expired",
                        )
                    })?;
                return Ok(TaskAdmissionResult::Replay(existing.snapshot()));
            }
            DedupDecision::Admit => {}
            DedupDecision::BypassForTaskCancel => {
                return Err(DomainError::new(
                    ErrorCode::InternalError,
                    "Task admission cannot bypass dedup",
                ));
            }
        }
        let capability = self.capabilities.current()?;
        require_ready(capability.context.readiness)?;
        let executor = crate::resolve_execution(&capability, admission.route)?;
        let queued = state
            .tasks
            .iter()
            .filter(|task| task.state() == TaskState::Queued)
            .count();
        if queued >= MAX_QUEUED_TASKS as usize {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "Task queue is full",
            ));
        }
        let reservation = admission.settlement_bound_bytes.max(RESERVE_FLOOR_BYTES);
        let total = state
            .total_committed_and_reserved()
            .and_then(|value| value.checked_add(TASK_RECORD_BYTES))
            .and_then(|value| value.checked_add(reservation))
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store capacity overflow"))?;
        if total > STORE_LIMIT_BYTES {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "store settlement capacity is full",
            ));
        }
        let mut lifecycle = TaskLifecycle::new();
        lifecycle.apply(TaskEvent::Queue)?;
        state.used_bytes += TASK_RECORD_BYTES;
        state.reserved_bytes += reservation;
        state.tasks.push(TaskRecord {
            task_id: admission.task_id,
            execution_id: admission.execution_id,
            lifecycle,
            tool: admission.tool,
            action: admission.action,
            created_at: admission.created_at,
            started_at: None,
            ended_at: None,
            waiting_reason: None,
            origin: TaskOrigin::Request {
                request_id: admission.request_id,
                executor: ExecutorRecord::from(&executor),
                route: admission.route,
                payload: Box::new(admission.payload),
            },
            result: None,
            error: None,
            reserved_bytes: reservation,
        });
        let snapshot = state.tasks.last().expect("Task was appended").snapshot();
        state.dedup.bind_task(
            state
                .tasks
                .last()
                .and_then(TaskRecord::request_id)
                .expect("request owns Task"),
            snapshot.task_id.clone(),
        )?;
        self.commit(state, admission.now_ms)?;
        Ok(TaskAdmissionResult::Admitted(snapshot))
    }

    pub async fn run_task(
        &self,
        task_id: &TaskId,
        started_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let permit =
            self.leaf_permits.acquire().await.map_err(|_| {
                DomainError::new(ErrorCode::InternalError, "execution permits closed")
            })?;
        let (execution, completion) = {
            let _guard = self.mutation.lock().await;
            let mut state = self.persistence.load()?;
            let task_index = state
                .tasks
                .iter()
                .position(|task| &task.task_id == task_id)
                .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
            if state.tasks[task_index].lifecycle.is_terminal() {
                return Ok(state.tasks[task_index].snapshot());
            }
            let TaskOrigin::Request {
                executor: admitted_executor,
                route,
                payload,
                ..
            } = state.tasks[task_index].origin.clone()
            else {
                return Err(DomainError::new(
                    ErrorCode::Unsupported,
                    "an AutomationExecution drives its own container Task",
                ));
            };
            let current = self.capabilities.current().and_then(|current| {
                require_ready(current.context.readiness)?;
                crate::resolve_execution(&current, route)
            });
            let current_executor = match current {
                Ok(executor) => executor,
                Err(error) => {
                    drop(_guard);
                    drop(permit);
                    return self
                        .settle(
                            task_id,
                            ExecutionOutcome::Failed {
                                error: domain_error(&error, "runtime.execution"),
                                encoded_bytes: RESERVE_FLOOR_BYTES,
                            },
                            true,
                            settlement_instant()?,
                            terminal_at_ms,
                        )
                        .await;
                }
            };
            if ExecutorRecord::from(&current_executor) != admitted_executor {
                drop(_guard);
                drop(permit);
                return self
                    .interrupt_before_execution(task_id, settlement_instant()?, terminal_at_ms)
                    .await;
            }
            state.tasks[task_index].lifecycle.apply(TaskEvent::Start)?;
            let now_ms = history_millis(&started_at)?;
            state.tasks[task_index].started_at = Some(started_at);
            let execution = AdmittedExecution {
                execution_id: state.tasks[task_index].execution_id.clone(),
                task_id: Some(state.tasks[task_index].task_id.clone()),
                executor: admitted_executor,
                payload: *payload,
            };
            self.commit(state, now_ms)?;
            let completion = self.executions.claim_and_start(execution.clone());
            (execution, completion)
        };
        let completion = match completion.await {
            Ok(completion) => completion,
            Err(failure) => {
                drop(permit);
                log_failure("runtime.execution", &failure);
                let outcome = if failure.error.code == ErrorCode::Cancelled {
                    ExecutionOutcome::Cancelled {
                        error: public_error(ErrorCode::Cancelled, "runtime.execution", false),
                        encoded_bytes: RESERVE_FLOOR_BYTES,
                    }
                } else {
                    ExecutionOutcome::Failed {
                        error: domain_error(&failure.error, "runtime.execution"),
                        encoded_bytes: RESERVE_FLOOR_BYTES,
                    }
                };
                return self
                    .settle(
                        task_id,
                        outcome,
                        failure.cleanup_verified,
                        settlement_instant()?,
                        terminal_at_ms,
                    )
                    .await;
            }
        };
        drop(permit);
        if completion.fence.runtime_epoch != execution.executor.fence.runtime_epoch
            || completion.fence.host_generation != execution.executor.fence.host_generation
            || completion.fence.runtime_instance_id != execution.executor.fence.runtime_instance_id
            || completion.capability_generation != execution.executor.capability_generation
        {
            return self
                .interrupt_after_stale_completion(task_id, settlement_instant()?, terminal_at_ms)
                .await;
        }
        self.settle(
            task_id,
            completion.outcome,
            completion.cleanup_verified,
            settlement_instant()?,
            terminal_at_ms,
        )
        .await
    }

    pub async fn cancel_task(
        &self,
        task_id: &TaskId,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let (execution_id, operation) = {
            let _guard = self.mutation.lock().await;
            let mut state = self.persistence.load()?;
            let task_index = state
                .tasks
                .iter()
                .position(|task| &task.task_id == task_id)
                .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
            if state.tasks[task_index].lifecycle.is_terminal()
                || state.tasks[task_index].lifecycle.cancel_requested()
            {
                return Ok(state.tasks[task_index].snapshot());
            }
            state.tasks[task_index]
                .lifecycle
                .apply(TaskEvent::RequestCancel)?;
            if matches!(
                state.tasks[task_index].origin,
                TaskOrigin::AutomationExecution { .. }
            ) {
                // A queued AutomationExecution settles with its container Task in this commit; a
                // running one observes the durable cancel request (S-AUTO-002).
                let execution_id = state.tasks[task_index].execution_id.clone();
                if matches!(
                    state.tasks[task_index].state(),
                    TaskState::Created | TaskState::Queued
                ) {
                    let operation = task_operation(&state.tasks[task_index]);
                    crate::settle_automation_in_state(
                        &mut state,
                        &execution_id,
                        crate::AutomationExecutionOutcome::Cancelled(public_error(
                            ErrorCode::Cancelled,
                            &operation,
                            false,
                        )),
                        &ended_at,
                    )?;
                }
                let snapshot = state
                    .task(task_id)
                    .map(TaskRecord::snapshot)
                    .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
                self.commit(state, terminal_at_ms)?;
                // Wake the running execution only after its cancel request is durable.
                self.request_automation_cancellation(&execution_id);
                return Ok(snapshot);
            }
            if matches!(
                state.tasks[task_index].state(),
                TaskState::Created | TaskState::Queued
            ) {
                let operation = task_operation(&state.tasks[task_index]);
                let error = public_error(ErrorCode::Cancelled, &operation, false);
                let terminal_growth = encoded_cancel_terminal_bytes(&ended_at, &error)?;
                let reservation = state.tasks[task_index].reserved_bytes;
                if terminal_growth > reservation {
                    return Err(DomainError::new(
                        ErrorCode::ResourceLimit,
                        "Task cancellation exceeds its settlement reservation",
                    ));
                }
                state.tasks[task_index]
                    .lifecycle
                    .apply(TaskEvent::SettleCancellation {
                        cleanup_verified: true,
                    })?;
                state.tasks[task_index].ended_at = Some(ended_at);
                state.tasks[task_index].error = Some(error);
                let request_id = state.tasks[task_index].request_id().cloned();
                state.used_bytes =
                    state
                        .used_bytes
                        .checked_add(terminal_growth)
                        .ok_or_else(|| {
                            DomainError::new(ErrorCode::ResourceLimit, "store size overflow")
                        })?;
                state.reserved_bytes =
                    state
                        .reserved_bytes
                        .checked_sub(reservation)
                        .ok_or_else(|| {
                            DomainError::new(ErrorCode::InternalError, "reservation underflow")
                        })?;
                if let Some(request_id) = &request_id {
                    state.dedup.settle(request_id, terminal_at_ms)?;
                }
                let snapshot = state.tasks[task_index].snapshot();
                self.commit(state, terminal_at_ms)?;
                return Ok(snapshot);
            }
            let execution_id = state.tasks[task_index].execution_id.clone();
            let operation = task_operation(&state.tasks[task_index]);
            self.commit(state, terminal_at_ms)?;
            (execution_id, operation)
        };
        let cancel_outcome = self.executions.cancel(&execution_id).await.map_err(|_| {
            DomainError::new(
                ErrorCode::CancelFailed,
                "owning executor could not complete cancellation",
            )
        })?;
        match cancel_outcome {
            crate::ExecutionCancelOutcome::Cancelled { cleanup_verified } => {
                let error = public_error(ErrorCode::Cancelled, &operation, false);
                let encoded_bytes = encoded_cancel_terminal_bytes(&ended_at, &error)?;
                self.settle(
                    task_id,
                    ExecutionOutcome::Cancelled {
                        error,
                        encoded_bytes,
                    },
                    cleanup_verified,
                    ended_at,
                    terminal_at_ms,
                )
                .await
            }
            crate::ExecutionCancelOutcome::CompletionWon => {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        let snapshot = self.get_task(task_id, terminal_at_ms).await?;
                        if matches!(
                            snapshot.state,
                            TaskState::Completed
                                | TaskState::Failed
                                | TaskState::Cancelled
                                | TaskState::Interrupted
                        ) {
                            return Ok(snapshot);
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .map_err(|_| {
                    DomainError::new(
                        ErrorCode::IoError,
                        "completed execution did not settle its Task",
                    )
                })?
            }
        }
    }

    pub async fn recover_old_instance(
        &self,
        old_instance_id: &UuidV4,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<usize, DomainError> {
        if self.host_control.recover(old_instance_id)? != RecoveryProof::Clean {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "prior execution cleanup is unverified",
            ));
        }
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        let interrupted = interrupt_lost_instance(&mut state, old_instance_id, &ended_at, terminal_at_ms)?;
        self.commit(state, terminal_at_ms)?;
        Ok(interrupted)
    }

    pub async fn handle_task_control(
        &self,
        call: TaskControlCall,
        ended_at: String,
        now_ms: u64,
    ) -> Result<serde_json::Value, DomainError> {
        let result = match call {
            TaskControlCall::List(input) => serde_json::to_value(TaskListResult {
                tasks: self
                    .list_tasks(input.states.as_deref(), input.limit as usize, now_ms)
                    .await?,
            }),
            TaskControlCall::Get(input) => {
                serde_json::to_value(self.get_task(&input.task_id, now_ms).await?)
            }
            TaskControlCall::Cancel(input) => {
                serde_json::to_value(self.cancel_task(&input.task_id, ended_at, now_ms).await?)
            }
        };
        result.map_err(|_| {
            DomainError::new(
                ErrorCode::InternalError,
                "Task-control result serialization failed",
            )
        })
    }

    pub async fn get_task(
        &self,
        task_id: &TaskId,
        _now_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let _guard = self.mutation.lock().await;
        let state = self.persistence.load()?;
        state
            .task(task_id)
            .map(|task| {
                let mut snapshot = task.snapshot();
                if snapshot.state == TaskState::Running && snapshot.tool == MotherTool::Command {
                    snapshot.command_output =
                        self.host_control.running_command_output(&task.execution_id);
                }
                snapshot
            })
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))
    }

    pub async fn list_tasks(
        &self,
        states: Option<&[TaskState]>,
        limit: usize,
        _now_ms: u64,
    ) -> Result<Vec<TaskSummary>, DomainError> {
        if !(1..=500).contains(&limit) || states.is_some_and(|states| states.len() > 7) {
            return Err(DomainError::invalid("Task list input is out of bounds"));
        }
        let _guard = self.mutation.lock().await;
        let state = self.persistence.load()?;
        let mut tasks = state
            .tasks
            .iter()
            .filter(|task| states.is_none_or(|states| states.contains(&task.state())))
            .map(TaskRecord::summary)
            .collect::<Vec<_>>();
        tasks.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.task_id.as_str().cmp(left.task_id.as_str()))
        });
        tasks.truncate(limit);
        Ok(tasks)
    }

    async fn interrupt_before_execution(
        &self,
        task_id: &TaskId,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        self.until_stored(|| {
            self.interrupt_before_execution_once(task_id, ended_at.clone(), terminal_at_ms)
        })
        .await
    }

    async fn interrupt_before_execution_once(
        &self,
        task_id: &TaskId,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        let task_index = state
            .tasks
            .iter()
            .position(|task| &task.task_id == task_id)
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
        if state.tasks[task_index].lifecycle.is_terminal() {
            return Ok(state.tasks[task_index].snapshot());
        }
        let reservation = state.tasks[task_index].reserved_bytes;
        let request_id = state.tasks[task_index].request_id().cloned();
        let operation = task_operation(&state.tasks[task_index]);
        state.tasks[task_index]
            .lifecycle
            .apply(TaskEvent::HostLost)?;
        state.tasks[task_index].ended_at = Some(ended_at);
        state.tasks[task_index].error =
            Some(public_error(ErrorCode::StaleAuthority, &operation, false));
        state.reserved_bytes = state
            .reserved_bytes
            .checked_sub(reservation)
            .ok_or_else(|| DomainError::new(ErrorCode::InternalError, "reservation underflow"))?;
        state.used_bytes = state
            .used_bytes
            .checked_add(RESERVE_FLOOR_BYTES.min(reservation))
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store size overflow"))?;
        if let Some(request_id) = &request_id {
            state.dedup.settle(request_id, terminal_at_ms)?;
        }
        let snapshot = state.tasks[task_index].snapshot();
        self.commit(state, terminal_at_ms)?;
        Ok(snapshot)
    }

    async fn interrupt_after_stale_completion(
        &self,
        task_id: &TaskId,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let error = public_error(ErrorCode::StaleAuthority, "runtime.execution", false);
        self.settle(
            task_id,
            ExecutionOutcome::Failed {
                error,
                encoded_bytes: RESERVE_FLOOR_BYTES,
            },
            false,
            ended_at,
            terminal_at_ms,
        )
        .await
    }

    async fn settle(
        &self,
        task_id: &TaskId,
        outcome: ExecutionOutcome,
        cleanup_verified: bool,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        self.until_stored(|| {
            self.settle_once(
                task_id,
                outcome.clone(),
                cleanup_verified,
                ended_at.clone(),
                terminal_at_ms,
            )
        })
        .await
    }

    async fn settle_once(
        &self,
        task_id: &TaskId,
        outcome: ExecutionOutcome,
        cleanup_verified: bool,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<TaskSnapshot, DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        let task = state
            .tasks
            .iter_mut()
            .find(|task| &task.task_id == task_id)
            .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "Task not found"))?;
        if !cleanup_verified {
            self.host_control.cleanup_unverified(
                &domain::AdmissionFence {
                    runtime_epoch: task.fence().runtime_epoch.clone(),
                    host_generation: task.fence().host_generation,
                    runtime_instance_id: task.fence().runtime_instance_id.clone(),
                },
                &task.execution_id,
            )?;
        }
        if task.lifecycle.is_terminal() {
            return Ok(task.snapshot());
        }
        let (encoded_bytes, mut event, result, error) = match outcome {
            ExecutionOutcome::Completed {
                result,
                encoded_bytes,
            } => (
                encoded_bytes,
                TaskEvent::Complete {
                    postcondition_verified: true,
                    cleanup_verified,
                },
                Some(result),
                None,
            ),
            ExecutionOutcome::Failed {
                error,
                encoded_bytes,
            } => (
                encoded_bytes,
                TaskEvent::Fail { cleanup_verified },
                None,
                Some(error),
            ),
            ExecutionOutcome::Cancelled {
                error,
                encoded_bytes,
            } => (
                encoded_bytes,
                TaskEvent::SettleCancellation { cleanup_verified },
                None,
                Some(error),
            ),
            ExecutionOutcome::SynchronousCompleted { encoded_bytes, .. } => (
                encoded_bytes,
                TaskEvent::Fail { cleanup_verified },
                None,
                Some(public_error(
                    ErrorCode::InternalError,
                    "runtime.execution",
                    false,
                )),
            ),
        };
        let terminal_growth = if encoded_bytes <= task.reserved_bytes && cleanup_verified {
            task.result = result;
            task.error = error;
            encoded_bytes
        } else {
            event = TaskEvent::Fail { cleanup_verified };
            task.result = None;
            task.error = Some(if cleanup_verified {
                public_error(ErrorCode::ResourceLimit, "runtime.execution", false)
            } else {
                cleanup_unverified_error("runtime.execution", error.and_then(|error| error.details))
            });
            RESERVE_FLOOR_BYTES.min(task.reserved_bytes)
        };
        if let Some(error) = &mut task.error
            && error.operation == "runtime.execution"
        {
            error.operation = format!("{}.{}", tool_token(task.tool), task.action);
        }
        task.lifecycle.apply(event)?;
        task.ended_at = Some(ended_at);
        state.used_bytes = state
            .used_bytes
            .checked_add(terminal_growth)
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store size overflow"))?;
        state.reserved_bytes = state
            .reserved_bytes
            .checked_sub(task.reserved_bytes)
            .ok_or_else(|| DomainError::new(ErrorCode::InternalError, "reservation underflow"))?;
        if let Some(request_id) = task.request_id() {
            state.dedup.settle(request_id, terminal_at_ms)?;
        }
        let snapshot = task.snapshot();
        self.commit(state, terminal_at_ms)?;
        Ok(snapshot)
    }

    async fn settle_synchronous(
        &self,
        request_id: &RequestId,
        outcome: ExecutionOutcome,
        cleanup_verified: bool,
        ended_at: String,
        terminal_at_ms: u64,
    ) -> Result<serde_json::Value, PublicError> {
        let _guard = self.mutation.lock().await;
        let mut state = self
            .persistence
            .load()
            .map_err(|error| domain_error(&error, "runtime.execution"))?;
        let record_index = state
            .synchronous_executions
            .iter()
            .position(|record| &record.request_id == request_id)
            .ok_or_else(|| public_error(ErrorCode::NotFound, "runtime.execution", false))?;
        if state.synchronous_executions[record_index]
            .state
            .is_terminal()
        {
            return synchronous_result(&state.synchronous_executions[record_index]);
        }
        if !cleanup_verified {
            let record = &state.synchronous_executions[record_index];
            self.host_control
                .cleanup_unverified(
                    &domain::AdmissionFence {
                        runtime_epoch: record.executor.fence.runtime_epoch.clone(),
                        host_generation: record.executor.fence.host_generation,
                        runtime_instance_id: record.executor.fence.runtime_instance_id.clone(),
                    },
                    &record.execution_id,
                )
                .map_err(|error| domain_error(&error, &record.operation))?;
        }
        let operation = state.synchronous_executions[record_index].operation.clone();
        let reservation = state.synchronous_executions[record_index].reserved_bytes;
        let outcome = measured_execution_outcome(outcome, &operation)?;
        let cause = match &outcome {
            ExecutionOutcome::Failed { error, .. } | ExecutionOutcome::Cancelled { error, .. } => {
                error.details.clone()
            }
            _ => None,
        };
        let (encoded_bytes, record_state, result, mut error) = match outcome {
            ExecutionOutcome::SynchronousCompleted {
                result,
                encoded_bytes,
            } if cleanup_verified && encoded_bytes <= reservation => (
                encoded_bytes,
                SynchronousExecutionState::Completed,
                Some(result),
                None,
            ),
            ExecutionOutcome::Failed {
                error,
                encoded_bytes,
            }
            | ExecutionOutcome::Cancelled {
                error,
                encoded_bytes,
            } if cleanup_verified && encoded_bytes <= reservation => (
                encoded_bytes,
                SynchronousExecutionState::Failed,
                None,
                Some(error),
            ),
            _ if !cleanup_verified => (
                RESERVE_FLOOR_BYTES.min(reservation),
                SynchronousExecutionState::Interrupted,
                None,
                Some(cleanup_unverified_error(&operation, cause)),
            ),
            _ => (
                RESERVE_FLOOR_BYTES.min(reservation),
                SynchronousExecutionState::Failed,
                None,
                Some(public_error(ErrorCode::ResourceLimit, &operation, false)),
            ),
        };
        if let Some(error) = &mut error {
            error.operation = operation.clone();
        }
        // This call is answered with the whole result; a replay is answered only from what the
        // record keeps, and a result over the retention bound is not kept.
        let answer = match (&result, &error) {
            (Some(result), _) => Ok(result.clone()),
            (None, Some(error)) => Err(error.clone()),
            (None, None) => Err(public_error(ErrorCode::InternalError, &operation, false)),
        };
        let (result, retained_bytes) = match result {
            Some(_) if encoded_bytes > RETAINED_RESULT_LIMIT_BYTES => {
                // What the record still yields is the replay refusal, so that is what it costs.
                let refusal = serde_json::to_vec(&unretained_replay_error(&operation))
                    .map_err(|_| public_error(ErrorCode::InternalError, &operation, false))?;
                (None, refusal.len() as u64)
            }
            result => (result, encoded_bytes),
        };
        {
            let record = &mut state.synchronous_executions[record_index];
            record.state = record_state;
            record.ended_at = Some(ended_at);
            record.result = result;
            record.error = error;
            record.terminal_bytes = retained_bytes;
        }
        state.used_bytes = state
            .used_bytes
            .checked_add(retained_bytes)
            .ok_or_else(|| public_error(ErrorCode::ResourceLimit, &operation, false))?;
        state.reserved_bytes = state
            .reserved_bytes
            .checked_sub(reservation)
            .ok_or_else(|| public_error(ErrorCode::InternalError, &operation, false))?;
        state
            .dedup
            .settle(request_id, terminal_at_ms)
            .map_err(|error| domain_error(&error, &operation))?;
        self.commit(state, terminal_at_ms)
            .map_err(|error| domain_error(&error, &operation))?;
        if let Some(waiter) = self
            .synchronous_waiters
            .lock()
            .expect("synchronous waiter lock")
            .remove(request_id.as_str())
        {
            let _ = waiter.notify.send(());
        }
        answer
    }

    /// Signals the owner of an admitted request. A caller can drop an unadmitted request.
    pub(crate) fn cancel_synchronous(
        &self,
        request_id: &RequestId,
        screen: Option<&crate::visual::ScreenPermit>,
    ) -> bool {
        let waiters = self
            .synchronous_waiters
            .lock()
            .expect("synchronous waiter lock");
        let Some(waiter) = waiters.get(request_id.as_str()) else {
            return false;
        };
        waiter.cancel.send_if_modified(|cancellation| {
            if cancellation.is_some() {
                return false;
            }
            *cancellation = Some(SynchronousCancellation {
                _screen: screen.cloned(),
            });
            true
        });
        true
    }

    /// Applies one Core-owned state transition under the mutation lock. The transition reports
    /// whether it changed canonical state; only a change is committed, and a failed transition
    /// commits nothing.
    pub(crate) async fn state_transition<T>(
        &self,
        now_ms: u64,
        transition: impl FnOnce(
            &mut RuntimeState,
            &CapabilitySnapshot,
        ) -> Result<(T, bool), DomainError>,
    ) -> Result<T, DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        let capability = self.capabilities.current()?;
        let (result, changed) = transition(&mut state, &capability)?;
        if changed {
            self.commit(state, now_ms)?;
        }
        Ok(result)
    }

    /// The revision is evidence that an idle candidate has seen no intervening canonical work.
    pub async fn idle_revision(&self) -> Result<Option<u64>, DomainError> {
        self.read_state(|state| Ok(state.can_idle().then_some(state.revision)))
            .await
    }

    /// Seeds the reason projection after recovery, before admitting any requests.
    pub async fn initialize_activity_reasons(&self) -> Result<(), DomainError> {
        self.read_state(|state| {
            self.activity_reasons.send_replace(state.activity_reasons());
            Ok(())
        })
        .await
    }

    pub fn committed_activity_reasons(&self) -> Vec<&'static str> {
        self.activity_reasons.borrow().clone()
    }

    /// Returns the idle revision alongside the exact Runtime reasons keeping it active, if any.
    pub async fn idle_activity(&self) -> Result<(Option<u64>, Vec<&'static str>), DomainError> {
        self.read_state(|state| {
            let reasons = state.activity_reasons();
            Ok((reasons.is_empty().then_some(state.revision), reasons))
        })
        .await
    }

    /// Keeps admission and automation commits closed while the host ends this idle instance.
    pub async fn lock_idle(
        &self,
        revision: u64,
    ) -> Result<Option<(OwnedMutexGuard<()>, bool)>, DomainError> {
        let guard = Arc::clone(&self.mutation).lock_owned().await;
        let state = self.persistence.load()?;
        Ok((state.revision == revision && state.can_idle())
            .then(|| (guard, state.requires_network_default_events())))
    }

    /// Runs one read against the current canonical state under the mutation lock.
    pub(crate) async fn read_state<T>(
        &self,
        read: impl FnOnce(&RuntimeState) -> Result<T, DomainError>,
    ) -> Result<T, DomainError> {
        let _guard = self.mutation.lock().await;
        let state = self.persistence.load()?;
        read(&state)
    }

    /// Commits one Core-only mutation that has no executor and retains its public result for the
    /// request's dedup window (S-CONTRACT-005). A rejected mutation commits nothing, so its
    /// request_id is not retained and a corrected request may reuse it.
    pub(crate) async fn retained_mutation(
        &self,
        request_id: RequestId,
        payload_sha256: String,
        now_ms: u64,
        mutate: impl FnOnce(&mut RuntimeState) -> Result<serde_json::Value, DomainError>,
    ) -> Result<serde_json::Value, DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        prune_expired_requests(&mut state, now_ms);
        match state
            .dedup
            .decide_and_reserve(request_id.clone(), payload_sha256, now_ms, false)?
        {
            DedupDecision::Replay => {
                return state
                    .retained_mutations
                    .iter()
                    .find(|record| record.request_id == request_id)
                    .map(|record| record.result.clone())
                    .ok_or_else(|| {
                        DomainError::new(
                            ErrorCode::InternalError,
                            "retained request has no retained mutation result",
                        )
                    });
            }
            DedupDecision::Admit => {}
            DedupDecision::BypassForTaskCancel => {
                return Err(DomainError::new(
                    ErrorCode::InternalError,
                    "a retained mutation cannot bypass dedup",
                ));
            }
        }
        require_ready(self.capabilities.current()?.context.readiness)?;
        let result = mutate(&mut state)?;
        let growth = retained_mutation_bytes(&result)?;
        let total = state
            .total_committed_and_reserved()
            .and_then(|value| value.checked_add(growth))
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store capacity overflow"))?;
        if total > STORE_LIMIT_BYTES {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "store capacity is full",
            ));
        }
        state.used_bytes = state
            .used_bytes
            .checked_add(growth)
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store size overflow"))?;
        state.dedup.settle(&request_id, now_ms)?;
        state.retained_mutations.push(RetainedMutationRecord {
            request_id,
            result: result.clone(),
        });
        self.commit(state, now_ms)?;
        Ok(result)
    }

    pub async fn prune_history_at(&self, now_ms: u64) -> Result<(), DomainError> {
        let _guard = self.mutation.lock().await;
        let mut state = self.persistence.load()?;
        if prune_history(&mut state, now_ms)? {
            self.commit_pruned(state)?;
        }
        Ok(())
    }

    fn commit(&self, mut state: RuntimeState, now_ms: u64) -> Result<(), DomainError> {
        prune_history(&mut state, now_ms)?;
        self.commit_pruned(state)
    }

    fn commit_pruned(&self, mut state: RuntimeState) -> Result<(), DomainError> {
        let active_tasks = state
            .tasks
            .iter()
            .filter(|task| !task.lifecycle.is_terminal())
            .count();
        let expected = state.revision;
        state.revision = state.revision.checked_add(1).ok_or_else(|| {
            DomainError::new(ErrorCode::ResourceLimit, "store revision exhausted")
        })?;
        let canonical_revision = state.revision;
        let activity_reasons = state.activity_reasons();
        if let Err(error) = self.persistence.compare_and_commit(expected, state) {
            // A conflict or a stale lease is another writer's turn; an I/O failure is this store's.
            if error.code == ErrorCode::IoError {
                self.store_failed.store(true, Ordering::Release);
                self.host_control.store_write_failed(&error);
                // The resident loop wakes to probe the store until it takes writes again.
                self.canonical_changes.notify_one();
                return Err(DomainError {
                    reason: STORE_WRITE_FAILED,
                    ..error
                });
            }
            return Err(error);
        }
        if self.store_failed.swap(false, Ordering::AcqRel) {
            self.host_control.store_write_recovered();
        }
        self.activity_reasons.send_replace(activity_reasons);
        self.host_control
            .task_activity_changed(active_tasks, canonical_revision);
        self.canonical_changes.notify_one();
        Ok(())
    }
}

fn require_ready(readiness: RuntimeReadiness) -> Result<(), DomainError> {
    if readiness == RuntimeReadiness::Ready {
        Ok(())
    } else {
        Err(DomainError::new(
            ErrorCode::CapabilityUnavailable,
            "Runtime is not ready for execution",
        ))
    }
}

/// Settles legacy work after guard recovery while 0.1.x maintenance still reads this store.
pub fn settle_legacy_work(
    store: &impl PersistencePort,
    prior_instances: &[UuidV4],
    ended_at: &str,
    now_ms: u64,
) -> Result<(), DomainError> {
    let mut state = store.load()?;
    let mut changed = false;
    for old_instance_id in prior_instances {
        changed |= interrupt_lost_instance(&mut state, old_instance_id, ended_at, now_ms)? != 0;
    }
    changed |= prune_history(&mut state, now_ms)?;
    if changed {
        let revision = state.revision;
        state.revision = revision.checked_add(1).ok_or_else(|| {
            DomainError::new(ErrorCode::ResourceLimit, "store revision exhausted")
        })?;
        store.compare_and_commit(revision, state)?;
    }
    Ok(())
}

fn interrupt_lost_instance(
    state: &mut RuntimeState,
    old_instance_id: &UuidV4,
    ended_at: &str,
    terminal_at_ms: u64,
) -> Result<usize, DomainError> {
    // Old-instance AutomationExecutions settle with their container Tasks and tombstones first;
    // the generic Task pass then skips those terminal Tasks.
    let mut interrupted = crate::interrupt_old_instance_automation_executions(
        state,
        old_instance_id,
        ended_at,
    )?;
    for task in &mut state.tasks {
        if !task.lifecycle.is_terminal() && &task.fence().runtime_instance_id == old_instance_id
        {
            task.lifecycle.apply(TaskEvent::HostLost)?;
            task.ended_at = Some(ended_at.to_owned());
            task.error = Some(public_error(
                ErrorCode::IoError,
                &format!("{}.{}", tool_token(task.tool), task.action),
                false,
            ));
            state.reserved_bytes = state
                .reserved_bytes
                .checked_sub(task.reserved_bytes)
                .ok_or_else(|| {
                    DomainError::new(ErrorCode::InternalError, "reservation underflow")
                })?;
            state.used_bytes = state
                .used_bytes
                .checked_add(RESERVE_FLOOR_BYTES.min(task.reserved_bytes))
                .ok_or_else(|| {
                    DomainError::new(ErrorCode::ResourceLimit, "store size overflow")
                })?;
            if let Some(request_id) = task.request_id() {
                state.dedup.settle(request_id, terminal_at_ms)?;
            }
            interrupted += 1;
        }
    }
    for execution in &mut state.synchronous_executions {
        if !execution.state.is_terminal()
            && &execution.executor.fence.runtime_instance_id == old_instance_id
        {
            execution.state = SynchronousExecutionState::Interrupted;
            execution.ended_at = Some(ended_at.to_owned());
            execution.error = Some(public_error(
                ErrorCode::IoError,
                &execution.operation,
                false,
            ));
            execution.terminal_bytes = RESERVE_FLOOR_BYTES.min(execution.reserved_bytes);
            state.reserved_bytes = state
                .reserved_bytes
                .checked_sub(execution.reserved_bytes)
                .ok_or_else(|| {
                DomainError::new(ErrorCode::InternalError, "reservation underflow")
            })?;
            state.used_bytes = state
                .used_bytes
                .checked_add(execution.terminal_bytes)
                .ok_or_else(|| {
                    DomainError::new(ErrorCode::ResourceLimit, "store size overflow")
                })?;
            state.dedup.settle(&execution.request_id, terminal_at_ms)?;
            interrupted += 1;
        }
    }
    Ok(interrupted)
}

fn prune_history(state: &mut RuntimeState, now_ms: u64) -> Result<bool, DomainError> {
    let tasks = trim_terminal_history(&mut state.tasks, now_ms, |task| {
        task.lifecycle
            .is_terminal()
            .then_some((task.ended_at.as_deref(), task.task_id.as_str()))
    })?;
    let executions =
        trim_terminal_history(&mut state.automation_executions, now_ms, |execution| {
            execution.is_terminal().then_some((
                execution.summary.ended_at.as_deref(),
                execution.summary.execution_id.as_str(),
            ))
        })?;
    state.used_bytes = state
        .used_bytes
        .saturating_sub(TASK_RECORD_BYTES.saturating_mul(tasks as u64))
        .saturating_sub(crate::AUTOMATION_EXECUTION_RECORD_BYTES.saturating_mul(executions as u64));
    let expired_requests = prune_expired_requests(state, now_ms);
    Ok(tasks != 0 || executions != 0 || expired_requests)
}

fn trim_terminal_history<T>(
    records: &mut Vec<T>,
    now_ms: u64,
    terminal: impl Fn(&T) -> Option<(Option<&str>, &str)>,
) -> Result<usize, DomainError> {
    let mut remove = vec![false; records.len()];
    let mut retained = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let Some((ended_at, id)) = terminal(record) else {
            continue;
        };
        let ended_at = ended_at.ok_or_else(|| {
            DomainError::new(ErrorCode::IoError, "terminal record has no end timestamp")
        })?;
        let ended_ms = history_millis(ended_at)?;
        if now_ms.saturating_sub(ended_ms) >= HISTORY_RETENTION_MS {
            remove[index] = true;
        } else {
            retained.push((ended_ms, id, index));
        }
    }
    let excess = retained.len().saturating_sub(MAX_TERMINAL_HISTORY);
    if excess > 0 {
        retained.sort_unstable();
        for (_, _, index) in retained.into_iter().take(excess) {
            remove[index] = true;
        }
    }
    let before = records.len();
    let mut decisions = remove.into_iter();
    records.retain(|_| !decisions.next().expect("one retention decision per record"));
    Ok(before - records.len())
}

/// Expired request results and their dedup keys leave the same candidate state.
fn prune_expired_requests(state: &mut RuntimeState, now_ms: u64) -> bool {
    if !state.dedup.prune_expired(now_ms) {
        return false;
    }
    let retained = state
        .dedup
        .entries()
        .iter()
        .map(|entry| &entry.request_id)
        .collect::<HashSet<_>>();
    let mut removed_bytes = 0_u64;
    state.synchronous_executions.retain(|execution| {
        let keep = retained.contains(&execution.request_id);
        if !keep {
            removed_bytes = removed_bytes
                .saturating_add(SYNCHRONOUS_RECORD_BYTES)
                .saturating_add(execution.terminal_bytes);
        }
        keep
    });
    state.retained_mutations.retain(|record| {
        let keep = retained.contains(&record.request_id);
        if !keep {
            removed_bytes =
                removed_bytes.saturating_add(retained_mutation_bytes(&record.result).unwrap_or(0));
        }
        keep
    });
    state.used_bytes = state.used_bytes.saturating_sub(removed_bytes);
    true
}

fn retained_mutation_bytes(result: &serde_json::Value) -> Result<u64, DomainError> {
    let encoded = serde_json::to_vec(result).map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "retained mutation result encoding failed",
        )
    })?;
    u64::try_from(encoded.len())
        .ok()
        .and_then(|bytes| bytes.checked_add(RETAINED_MUTATION_RECORD_BYTES))
        .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store size overflow"))
}

fn measured_execution_outcome(
    outcome: ExecutionOutcome,
    operation: &str,
) -> Result<ExecutionOutcome, PublicError> {
    match outcome {
        ExecutionOutcome::SynchronousCompleted {
            result,
            encoded_bytes: _,
        } => {
            let measured = serde_json::to_vec(&result)
                .map_err(|_| public_error(ErrorCode::InternalError, operation, false))?
                .len() as u64;
            Ok(ExecutionOutcome::SynchronousCompleted {
                result,
                encoded_bytes: measured,
            })
        }
        ExecutionOutcome::Failed {
            error,
            encoded_bytes: _,
        } => {
            let measured = serde_json::to_vec(&error)
                .map_err(|_| public_error(ErrorCode::InternalError, operation, false))?
                .len() as u64;
            Ok(ExecutionOutcome::Failed {
                error,
                encoded_bytes: measured,
            })
        }
        ExecutionOutcome::Cancelled {
            error,
            encoded_bytes: _,
        } => {
            let measured = serde_json::to_vec(&error)
                .map_err(|_| public_error(ErrorCode::InternalError, operation, false))?
                .len() as u64;
            Ok(ExecutionOutcome::Cancelled {
                error,
                encoded_bytes: measured,
            })
        }
        task => Ok(task),
    }
}

fn synchronous_result(
    record: &SynchronousExecutionRecord,
) -> Result<serde_json::Value, PublicError> {
    match record.state {
        // A result over the retention bound answered its own call only: a replay is told so and
        // must not run the operation a second time under the same request.
        SynchronousExecutionState::Completed => record
            .result
            .clone()
            .ok_or_else(|| unretained_replay_error(&record.operation)),
        SynchronousExecutionState::Failed | SynchronousExecutionState::Interrupted => Err(record
            .error
            .clone()
            .unwrap_or_else(|| public_error(ErrorCode::InternalError, &record.operation, false))),
        SynchronousExecutionState::Running => Err(public_error(
            ErrorCode::InternalError,
            &record.operation,
            false,
        )),
    }
}

/// The wall-clock instant of a settlement, which only the settling path can observe.
fn settlement_instant() -> Result<String, DomainError> {
    crate::BoottimeClock.wall().map(|(timestamp, _)| timestamp)
}

pub(crate) fn history_millis(timestamp: &str) -> Result<u64, DomainError> {
    DateTime::parse_from_rfc3339(timestamp)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "history timestamp is invalid"))?
        .timestamp_millis()
        .try_into()
        .map_err(|_| DomainError::new(ErrorCode::IoError, "history timestamp is invalid"))
}

fn encoded_cancel_terminal_bytes(ended_at: &str, error: &PublicError) -> Result<u64, DomainError> {
    serde_json::to_vec(&serde_json::json!({
        "ended_at": ended_at,
        "cancel_requested": true,
        "error": error,
    }))
    .map(|bytes| bytes.len() as u64)
    .map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "Task cancellation settlement encoding failed",
        )
    })
}

/// What a replay of a request whose result was not retained answers with.
fn unretained_replay_error(operation: &str) -> PublicError {
    PublicError {
        message: Some(
            "This request already ran and its result was too large to keep for replay. Send the \
             call again as a new request."
                .to_owned(),
        ),
        ..public_error(ErrorCode::ResourceLimit, operation, false)
    }
}

fn public_error(code: ErrorCode, operation: &str, retryable: bool) -> PublicError {
    PublicError {
        code,
        operation: operation.to_owned(),
        retryable,
        message: None,
        capability: None,
        details: None,
    }
}

/// The settled error data of a Runtime failure: the step that failed and, when the operating
/// system refused it, the system's own description, so two failures sharing a code differ.
pub(crate) fn failure_details(error: &DomainError) -> BTreeMap<String, ErrorDetailValue> {
    let mut details = BTreeMap::from([(
        "reason".to_owned(),
        ErrorDetailValue::String(error.reason.to_owned()),
    )]);
    if let Some(peer_reason) = &error.peer_reason {
        details.insert(
            "peer_reason".to_owned(),
            ErrorDetailValue::String(peer_reason.clone()),
        );
    }
    if let Some(errno) = error.os_error {
        details.insert(
            "os_error".to_owned(),
            ErrorDetailValue::String(std::io::Error::from_raw_os_error(errno).to_string()),
        );
    }
    details
}

/// An execution that failed below the Runtime also goes to stderr, which the root supervisor
/// keeps, so its cause outlives the pruned execution record.
fn log_failure(operation: &str, failure: &crate::ExecutionFailure) {
    if failure.error.code == ErrorCode::Cancelled {
        return;
    }
    let peer_reason = failure
        .error
        .peer_reason
        .as_ref()
        .map(|reason| format!(": {reason}"))
        .unwrap_or_default();
    let os_error = failure
        .error
        .os_error
        .map(|errno| format!(" ({})", std::io::Error::from_raw_os_error(errno)))
        .unwrap_or_default();
    eprintln!(
        "harnessgeek runtime: {operation} failed: {:?} {}{peer_reason}{os_error}; cleanup verified: {}",
        failure.error.code, failure.error.reason, failure.cleanup_verified,
    );
}

/// A stale reference is the one failure HarnessGeek knows a fresh observation resolves.
fn domain_error(error: &DomainError, operation: &str) -> PublicError {
    PublicError {
        details: Some(failure_details(error)),
        ..public_error(
            error.code,
            operation,
            error.code == ErrorCode::StaleReference,
        )
    }
}

/// Unprovable cleanup keeps the details of the failure that led to it, when there was one.
fn cleanup_unverified_error(
    operation: &str,
    cause: Option<BTreeMap<String, ErrorDetailValue>>,
) -> PublicError {
    let mut details = cause.unwrap_or_default();
    details.insert(
        "cleanup_unverified".to_owned(),
        ErrorDetailValue::Boolean(true),
    );
    PublicError {
        details: Some(details),
        ..public_error(ErrorCode::IoError, operation, false)
    }
}

fn task_operation(task: &TaskRecord) -> String {
    format!("{}.{}", tool_token(task.tool), task.action)
}

fn tool_token(tool: MotherTool) -> &'static str {
    match tool {
        MotherTool::Context => "context",
        MotherTool::Filesystem => "filesystem",
        MotherTool::Command => "command",
        MotherTool::Network => "network",
        MotherTool::Visual => "visual",
        MotherTool::Android => "android",
        MotherTool::Automation => "automation",
        MotherTool::TaskControl => "task_control",
    }
}
