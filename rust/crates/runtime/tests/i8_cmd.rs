//! I8-CMD: the root host Command surface over the shared semantic handler.
//!
//! Every test here drives `NativeCommandExecutionSurface` as the daemon host does, with a
//! scripted process primitive standing in for the daemon root runner. That isolates the shared
//! handler's public meaning from transport mechanics: result/error projection, exact
//! requested/actual root identity, and one owner for timeout, cancellation, reap and output.

use contract::{
    Availability, CapabilityState, CommandCall, CommandFailureCode, CommandRunInput,
    CommandTerminalState, ErrorCode, ExecutionClass, GrantFacts, RunAs, RuntimeHost,
    RuntimeReadiness, TaskTerminalResult, UuidV4,
};
use domain::{
    AdmissionFence, CapabilityContext, DomainError, ExecutorRequest, ProviderGenerations,
    ResolverFacts,
};
use runtime::{
    AdmittedExecution, AndroidCommandSettlement, CapabilitySnapshot, CommandProcessCause,
    CommandProcessOutcome, CommandProcessPort, CommandProcessRequest, CommandProcessSettlement,
    ExecutionCancelOutcome, ExecutionCompletion, ExecutionFailure, ExecutionOutcome,
    ExecutionPayload, ExecutionPort, ExecutorRecord, LocalExecutionClaim, LocalExecutionClaims,
    NativeCommandExecutionSurface, OutputFiles, ProviderToken, RESERVE_FLOOR_BYTES, RecoveryProof,
    RuntimeCore, SynchronousAdmission, TaskAdmission, command_executor_request,
    command_settlement_bound_bytes,
    fakes::{FakeArtifacts, FakeCapabilities, FakeExecutions, FakeHostControl, FakePersistence},
    validate_command_input, validate_command_process_request,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration as StdDuration,
};

static MAGISK_IDENTITIES: [RunAs; 1] = [RunAs::Root];

const MAGISK_INSTANCE: u64 = 0x22;

fn uuid(prefix: u32, value: u64) -> UuidV4 {
    UuidV4::parse(format!("{prefix:08x}-0000-4000-8000-{value:012x}")).unwrap()
}

const fn availability(state: CapabilityState) -> Availability {
    Availability {
        state,
        reason: None,
    }
}

fn grants(state: CapabilityState) -> GrantFacts {
    GrantFacts {
        android_local_network: availability(state),
        android_notifications: availability(state),
        magisk_module: availability(state),
        magisk_root: availability(state),
        magisk_framework: availability(state),
        magisk_launch: availability(state),
        magisk_clipboard: availability(state),
        magisk_notifications: availability(state),
        magisk_wake_alarm: availability(state),
        execution_root_guard: availability(state),
    }
}

#[derive(Clone, Copy)]
struct Facts {
    magisk_native: CapabilityState,
    host_generation: u64,
    magisk_generation: u64,
    instance: u64,
}

fn magisk_facts(instance: u64) -> Facts {
    Facts {
        magisk_native: CapabilityState::Available,
        host_generation: 7,
        magisk_generation: 9_002,
        instance,
    }
}

fn capability(facts: Facts) -> CapabilitySnapshot {
    CapabilitySnapshot {
        grants: grants(CapabilityState::Available),
        context: CapabilityContext {
            sdk_int: 37,
            host: RuntimeHost::MagiskBackend,
            readiness: RuntimeReadiness::Ready,
        },
        resolver_facts: ResolverFacts {
            magisk_native: facts.magisk_native,
            magisk_framework: CapabilityState::Available,
            magisk_launch: CapabilityState::Available,
            magisk_clipboard: CapabilityState::Available,
            magisk_notifications: CapabilityState::Available,
            generations: ProviderGenerations {
                magisk_native: facts.magisk_generation,
                magisk_framework: facts.host_generation,
            },
        },
        fence: AdmissionFence {
            runtime_epoch: uuid(0x8100_0000, 1),
            host_generation: facts.host_generation,
            runtime_instance_id: uuid(0x8100_0000, facts.instance),
        },
    }
}

fn provider_generation(facts: Facts, provider: ProviderToken) -> u64 {
    match provider {
        ProviderToken::MagiskNative => facts.magisk_generation,
        other => panic!("no generation fixture for {other:?}"),
    }
}

fn native_identity(_facts: Facts) -> RunAs {
    RunAs::Root
}

fn run_call(run_as: RunAs, as_task: bool) -> CommandCall {
    CommandCall::Run(CommandRunInput {
        command: "printf 'hello'".to_owned(),
        run_as,
        cwd: Some("/data/local/tmp".to_owned()),
        stdin: None,
        timeout_ms: 30_000,
        max_output_bytes: 65_536,
        as_task,
    })
}

/// Admits one Command exactly as `RuntimeCore` does, so the executor record carries the
/// provider, class and generation the handler later re-checks.
fn admitted(facts: Facts, call: &CommandCall, instance: u64) -> AdmittedExecution {
    let capability = capability(facts);
    let CommandCall::Run(input) = call;
    let executor = domain::resolve_executor(
        capability.context.host,
        capability.fence.clone(),
        capability.resolver_facts,
        ExecutorRequest::Command(input.run_as),
    )
    .expect("the fixture admits the requested identity");
    AdmittedExecution {
        execution_id: uuid(0x8500_0000, instance),
        task_id: None,
        executor: ExecutorRecord::from(&executor),
        payload: ExecutionPayload::CommandCall(call.clone()),
    }
}

/// The executor record an already-admitted Command carries, rewritten to the identity and
/// provider under test, so a mismatch after admission is observable without inventing an
/// admission the resolver would refuse.
fn mismatched(
    facts: Facts,
    call: &CommandCall,
    provider: ProviderToken,
    instance: u64,
) -> AdmittedExecution {
    let mut execution = admitted(facts, &run_call(native_identity(facts), false), instance);
    execution.payload = ExecutionPayload::CommandCall(call.clone());
    execution.executor.provider = provider;
    execution
}

fn outcome(cause: CommandProcessCause, exit_code: Option<i32>) -> CommandProcessOutcome {
    CommandProcessOutcome {
        cause,
        exit_code,
        stdout: b"hello\n".to_vec(),
        stdout_truncated: false,
        stderr: Vec::new(),
        stderr_truncated: false,
    }
}

fn exited(exit_code: i32) -> CommandProcessSettlement {
    CommandProcessSettlement {
        outcome: outcome(CommandProcessCause::Exited, Some(exit_code)),
        cleanup_verified: true,
    }
}

/// One scripted process primitive. It records every request, returns the scripted
/// settlement for the admitted identity, and can hold a run open until its claim is
/// cancelled — which is what a real runner does while it polls that claim.
#[derive(Clone, Default)]
struct ScriptedPort {
    state: Arc<PortState>,
}

#[derive(Default)]
struct PortState {
    scripts: Mutex<BTreeMap<String, Result<CommandProcessSettlement, ExecutionFailure>>>,
    requests: Mutex<Vec<CommandProcessRequest>>,
    entered: Mutex<usize>,
    hold: Mutex<bool>,
}

fn key(run_as: RunAs) -> String {
    format!("{run_as:?}")
}

impl ScriptedPort {
    fn new() -> Self {
        Self::default()
    }

    fn script(&self, run_as: RunAs, result: Result<CommandProcessSettlement, ExecutionFailure>) {
        self.state
            .scripts
            .lock()
            .expect("script lock")
            .insert(key(run_as), result);
    }

    fn requests(&self) -> Vec<CommandProcessRequest> {
        self.state.requests.lock().expect("request lock").clone()
    }

    fn entered(&self) -> usize {
        *self.state.entered.lock().expect("entry lock")
    }

    fn hold(&self) {
        *self.state.hold.lock().expect("hold lock") = true;
    }
}

impl CommandProcessPort for ScriptedPort {
    fn run(
        &self,
        _execution: &AdmittedExecution,
        request: CommandProcessRequest,
        claim: &LocalExecutionClaim,
    ) -> Result<CommandProcessSettlement, ExecutionFailure> {
        self.state
            .requests
            .lock()
            .expect("request lock")
            .push(request.clone());
        *self.state.entered.lock().expect("entry lock") += 1;
        if *self.state.hold.lock().expect("hold lock") {
            // A held run settles only through the claim it was given, like every real
            // runner: cancellation is observed, never injected.
            loop {
                if claim.checkpoint().is_err() {
                    return Err(ExecutionFailure {
                        error: DomainError::new(ErrorCode::Cancelled, "execution was cancelled"),
                        cleanup_verified: true,
                    });
                }
                std::thread::sleep(StdDuration::from_millis(5));
            }
        }
        match self
            .state
            .scripts
            .lock()
            .expect("script lock")
            .get(&key(request.run_as))
        {
            Some(Ok(scripted)) => Ok(scripted.clone()),
            Some(Err(failure)) => Err(failure.clone()),
            None => Err(ExecutionFailure {
                error: DomainError::new(
                    ErrorCode::InternalError,
                    "the scripted process primitive was not given a settlement",
                ),
                cleanup_verified: true,
            }),
        }
    }
}

type Surface = NativeCommandExecutionSurface<FakeCapabilities, ScriptedPort>;

fn surface(
    capabilities: FakeCapabilities,
    identities: &'static [RunAs],
    port: ScriptedPort,
) -> Surface {
    NativeCommandExecutionSurface::new(
        OutputFiles::new(&std::env::temp_dir()),
        capabilities,
        identities,
        port,
    )
}

async fn start(
    surface: &Surface,
    execution: AdmittedExecution,
) -> Result<ExecutionCompletion, ExecutionFailure> {
    surface.claim_and_start(execution).await
}

fn magisk_capabilities() -> FakeCapabilities {
    FakeCapabilities::new(capability(magisk_facts(MAGISK_INSTANCE)))
}

fn capabilities_of(facts: Facts) -> FakeCapabilities {
    FakeCapabilities::new(capability(facts))
}

fn identities_of(_facts: Facts) -> &'static [RunAs] {
    &MAGISK_IDENTITIES
}

/// The synchronous public result of one admitted Command, or a failure for anything that
/// is not a terminal command result.
fn public_result(completion: &ExecutionCompletion) -> &serde_json::Value {
    match &completion.outcome {
        ExecutionOutcome::SynchronousCompleted { result, .. } => result,
        other => panic!("expected a synchronous command result, found {other:?}"),
    }
}

#[tokio::test]
async fn i8_cmd_g01_root_surface_projects_public_result_and_error_semantics() {
    let magisk = magisk_facts(MAGISK_INSTANCE);

    let scripted_cases = [
        exited(0),
        exited(7),
        CommandProcessSettlement {
            outcome: outcome(CommandProcessCause::Timeout, None),
            cleanup_verified: true,
        },
    ];
    for scripted in scripted_cases {
        let magisk_port = ScriptedPort::new();
        magisk_port.script(RunAs::Root, Ok(scripted.clone()));

        let root_call = run_call(RunAs::Root, false);
        let magisk_surface = surface(
            magisk_capabilities(),
            &MAGISK_IDENTITIES,
            magisk_port.clone(),
        );
        let from_magisk = start(&magisk_surface, admitted(magisk, &root_call, 2))
            .await
            .unwrap();

        let expected = match scripted.outcome.cause {
            CommandProcessCause::Exited if scripted.outcome.exit_code == Some(0) => {
                ("completed", None, Some(0))
            }
            CommandProcessCause::Exited => ("failed", Some("EXECUTION_FAILED"), Some(7)),
            CommandProcessCause::Timeout => ("failed", Some("TIMEOUT"), None),
            other => panic!("unsupported scripted cause {other:?}"),
        };
        let result = public_result(&from_magisk);
        assert_eq!(result["state"], expected.0);
        assert_eq!(
            result.get("failure_code").and_then(|value| value.as_str()),
            expected.1
        );
        assert_eq!(
            result.get("exit_code").and_then(|value| value.as_i64()),
            expected.2.map(i64::from)
        );
        assert_eq!(result["stdout"], "hello\n");
        assert_eq!(result["stderr"], "");
        assert_eq!(result["stdout_truncated"], false);
        assert_eq!(result["stderr_truncated"], false);
        assert!(result.get("stdout_path").is_none());
        assert!(result.get("stderr_path").is_none());
        assert_eq!(result["requested_run_as"], "root");
        assert_eq!(result["actual_run_as"], "root");

        let requests = magisk_port.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].run_as, RunAs::Root);
        assert_eq!(requests[0].program, "/system/bin/sh");
        assert_eq!(requests[0].arguments, vec!["-c", "printf 'hello'"]);
        assert_eq!(requests[0].cwd.as_deref(), Some("/data/local/tmp"));
        assert_eq!(requests[0].timeout_ms, 30_000);
        assert_eq!(requests[0].max_output_bytes, 65_536);
        assert_eq!(requests[0].stdin, None);
    }

    // Unverified cleanup and lost owner are structured failures, never terminal results.
    let root_call = run_call(RunAs::Root, false);
    for cause in [CommandProcessCause::Exited, CommandProcessCause::OwnerLost] {
        let unverified = CommandProcessSettlement {
            outcome: outcome(cause, (cause == CommandProcessCause::Exited).then_some(0)),
            cleanup_verified: false,
        };
        let magisk_port = ScriptedPort::new();
        magisk_port.script(RunAs::Root, Ok(unverified));
        let magisk_surface = surface(magisk_capabilities(), &MAGISK_IDENTITIES, magisk_port);
        let err = start(&magisk_surface, admitted(magisk, &root_call, 4))
            .await
            .unwrap_err();
        assert_eq!(err.error.code, ErrorCode::IoError);
        assert!(!err.cleanup_verified);
    }

    // A cancelled process reports cancellation and carries cleanup uncertainty.
    let unverified = CommandProcessSettlement {
        outcome: outcome(CommandProcessCause::Cancelled, None),
        cleanup_verified: false,
    };
    let magisk_port = ScriptedPort::new();
    magisk_port.script(RunAs::Root, Ok(unverified));
    let magisk_surface = surface(magisk_capabilities(), &MAGISK_IDENTITIES, magisk_port);
    let completion = start(&magisk_surface, admitted(magisk, &root_call, 8))
        .await
        .unwrap();
    assert!(!completion.cleanup_verified);
    match &completion.outcome {
        ExecutionOutcome::Cancelled { error, .. } => {
            assert_eq!(error.code, ErrorCode::Cancelled);
            assert_eq!(error.operation, "command.run");
        }
        other => panic!("expected a cancellation, found {other:?}"),
    }

    // Out-of-range request is INVALID_ARGUMENT before reaching the process primitive.
    let mut invalid = run_call(RunAs::Root, false);
    let CommandCall::Run(input) = &mut invalid;
    input.timeout_ms = 3_600_001;
    assert_eq!(
        validate_command_input(&invalid).unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    let probing = ScriptedPort::new();
    probing.script(RunAs::Root, Ok(exited(0)));
    let magisk_surface = surface(magisk_capabilities(), &MAGISK_IDENTITIES, probing.clone());
    let failure = start(&magisk_surface, admitted(magisk, &invalid, 5))
        .await
        .unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::InvalidArgument);
    assert!(failure.cleanup_verified);
    assert!(probing.requests().is_empty());

    // `as_task=true` keeps the complete R-CMD-006 result inside the Task terminal shape.
    let port = ScriptedPort::new();
    port.script(RunAs::Root, Ok(exited(3)));
    let task_call = run_call(RunAs::Root, true);
    let magisk_surface = surface(magisk_capabilities(), &MAGISK_IDENTITIES, port);
    let mut execution = admitted(magisk, &task_call, 6);
    execution.task_id = Some(uuid(0x8600_0000, 6));
    let completion = start(&magisk_surface, execution).await.unwrap();
    match &completion.outcome {
        ExecutionOutcome::Completed { result, .. } => match result {
            TaskTerminalResult::Command(result) => {
                assert_eq!(result.state, CommandTerminalState::Failed);
                assert_eq!(
                    result.failure_code,
                    Some(CommandFailureCode::ExecutionFailed)
                );
                assert_eq!(result.exit_code, Some(3));
                assert_eq!(result.requested_run_as, RunAs::Root);
                assert_eq!(result.actual_run_as, RunAs::Root);
                assert_eq!(result.execution_class, ExecutionClass::Magisk);
                assert_eq!(result.stdout.as_deref(), Some("hello\n"));
            }
            other => panic!("expected a Command task result, found {other:?}"),
        },
        other => panic!("expected a completed Task, found {other:?}"),
    }
}

/// Gate 02: the reported requested and actual identity is exactly the admitted root identity.
#[tokio::test]
async fn i8_cmd_g02_requested_and_actual_identity_are_exact() {
    let magisk = magisk_facts(MAGISK_INSTANCE);
    let call = run_call(RunAs::Root, false);
    let execution = admitted(magisk, &call, 10);
    assert_eq!(execution.executor.provider, ProviderToken::MagiskNative);
    assert_eq!(
        execution.executor.capability_generation,
        provider_generation(magisk, ProviderToken::MagiskNative)
    );
    let port = ScriptedPort::new();
    port.script(RunAs::Root, Ok(exited(0)));
    let runner = surface(capabilities_of(magisk), identities_of(magisk), port.clone());
    let result = public_result(&start(&runner, execution).await.unwrap()).clone();
    assert_eq!(result["requested_run_as"], "root");
    assert_eq!(result["actual_run_as"], "root");
    assert_eq!(port.requests()[0].run_as, RunAs::Root);

    // `app` and `shell` are unavailable on the root host, refused rather than run as root.
    for run_as in [RunAs::App, RunAs::Shell] {
        assert_eq!(
            command_executor_request(&capability(magisk), &run_call(run_as, false))
                .unwrap_err()
                .code,
            ErrorCode::RunAsUnavailable
        );
    }

    // Already-admitted execution whose payload or provider disagrees with root admission is stale.
    let mismatch_cases = [
        (run_call(RunAs::App, false), ProviderToken::MagiskNative, 13),
        (
            run_call(RunAs::Root, false),
            ProviderToken::MagiskFramework,
            14,
        ),
    ];
    for (bad_call, provider, instance) in mismatch_cases {
        let port = ScriptedPort::new();
        port.script(RunAs::Root, Ok(exited(0)));
        let runner = surface(capabilities_of(magisk), identities_of(magisk), port.clone());
        let execution = mismatched(magisk, &bad_call, provider, instance);
        let failure = start(&runner, execution).await.unwrap_err();
        assert_eq!(failure.error.code, ErrorCode::StaleAuthority);
        assert!(failure.cleanup_verified);
        assert!(port.requests().is_empty());
    }
}

/// Gate 03: root command execution requires `magisk.root` and checks its generation fence.
#[tokio::test]
async fn i8_cmd_g03_root_authority_and_generation_are_enforced() {
    let magisk = magisk_facts(MAGISK_INSTANCE);
    let without_root = Facts {
        magisk_native: CapabilityState::Unavailable,
        ..magisk
    };
    assert_eq!(
        command_executor_request(&capability(without_root), &run_call(RunAs::Root, false))
            .unwrap_err()
            .code,
        ErrorCode::CapabilityUnavailable
    );
    assert!(command_executor_request(&capability(magisk), &run_call(RunAs::Root, false)).is_ok());

    let port = ScriptedPort::new();
    port.script(RunAs::Root, Ok(exited(0)));
    let mut stale = capability(magisk);
    stale.resolver_facts.generations.magisk_native += 1;
    let runner = surface(FakeCapabilities::new(stale), &MAGISK_IDENTITIES, port.clone());
    let failure = start(&runner, admitted(magisk, &run_call(RunAs::Root, false), 26))
        .await
        .unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::StaleAuthority);
    assert!(port.requests().is_empty());
}

/// Gate 04: cancellation is observed through the one claim the runner already holds, and
/// the cancelled execution emits no competing command result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i8_cmd_g04_cancellation_reaches_the_runner_and_emits_no_competing_result() {
    let magisk = magisk_facts(MAGISK_INSTANCE);

    for facts in [magisk] {
        let port = ScriptedPort::new();
        port.hold();
        let call = run_call(native_identity(facts), false);
        let execution = admitted(facts, &call, 31);
        let execution_id = execution.execution_id.clone();
        let runner = Arc::new(surface(
            capabilities_of(facts),
            identities_of(facts),
            port.clone(),
        ));
        let owned = Arc::clone(&runner);
        let running = tokio::spawn(async move { owned.claim_and_start(execution).await });
        tokio::time::timeout(StdDuration::from_secs(5), async {
            while port.entered() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the process runner reached the claimed execution");

        let outcome = runner.cancel(&execution_id).await.unwrap();
        assert_eq!(
            outcome,
            ExecutionCancelOutcome::Cancelled {
                cleanup_verified: true
            },
            "cancellation must be the claim's outcome on MagiskBackend"
        );
        let ExecutionCompletion {
            outcome,
            cleanup_verified,
            ..
        } = tokio::time::timeout(StdDuration::from_secs(5), running)
            .await
            .expect("the runner settled after cancellation")
            .unwrap()
            .unwrap();
        assert!(cleanup_verified);
        match outcome {
            ExecutionOutcome::Cancelled {
                error,
                encoded_bytes,
            } => {
                assert_eq!(error.code, ErrorCode::Cancelled);
                assert_eq!(error.operation, "command.run");
                assert!(!error.retryable);
                assert_eq!(encoded_bytes, RESERVE_FLOOR_BYTES);
            }
            other => panic!("cancellation emitted a competing result: {other:?}"),
        }
        // One settlement, one recorded process request, one claim.
        assert_eq!(port.requests().len(), 1);
        assert_eq!(port.entered(), 1);
        assert_eq!(
            runner.cancel(&execution_id).await.unwrap(),
            ExecutionCancelOutcome::CompletionWon
        );
    }
}

/// Gate 04: the synchronous cancellation entry point trips the same claim the runner
/// polls, and one claim admits one execution identity at a time.
#[tokio::test]
async fn i8_cmd_g04_request_cancel_trips_the_same_claim_the_runner_polls() {
    let claims = LocalExecutionClaims::default();
    let execution_id = uuid(0x8600_0000, 1);
    let claim = claims.claim(execution_id.clone()).unwrap();
    assert!(claims.contains(&execution_id));
    assert!(!claims.cancel_requested(&execution_id));
    assert!(claim.checkpoint().is_ok());

    // An unknown execution has nothing to cancel, which is what `cancel` reports as
    // `CompletionWon`.
    assert!(!claims.request_cancel(&uuid(0x8600_0000, 99)));
    assert!(!claims.cancel_requested(&uuid(0x8600_0000, 99)));

    // The runner's own poll observes the request made from another thread.
    assert!(claims.request_cancel(&execution_id));
    assert!(claims.cancel_requested(&execution_id));
    assert_eq!(claim.checkpoint().unwrap_err().code, ErrorCode::Cancelled);

    // Settlement releases the claim, so the identity becomes claimable again exactly once.
    claims.finish(&claim, true);
    assert!(!claims.contains(&execution_id));
    assert!(!claims.cancel_requested(&execution_id));
    assert!(!claims.request_cancel(&execution_id));
    let reclaimed = claims.claim(execution_id.clone()).unwrap();
    assert_eq!(reclaimed.execution_id(), &execution_id);
    let duplicate = claims
        .claim(execution_id)
        .err()
        .expect("a second claim on the same identity is refused");
    assert_eq!(duplicate.code, ErrorCode::InvalidArgument);
    assert!(reclaimed.cleanup_is_verified());
    assert!(reclaimed.checkpoint().is_ok());
}

/// Gate 04: a retained stream beyond the inline bound is written to a file, and
/// the settlement the two surfaces exchange keeps every terminal cause distinct.
#[tokio::test]
async fn i8_cmd_g04_retained_output_keeps_complete_bytes_and_two_excerpts() {
    let magisk = magisk_facts(MAGISK_INSTANCE);
    let mut long_stdout = vec![b'a'; 70_000];
    long_stdout[32_768..37_232].fill(b'x');
    long_stdout[37_232..].fill(b'z');
    let long_stderr = vec![b'b'; 70_000];

    for as_task in [false, true] {
        let facts = magisk;
        let directory =
            std::env::temp_dir().join(format!("harnessgeek-command-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let port = ScriptedPort::new();
        port.script(
            native_identity(facts),
            Ok(CommandProcessSettlement {
                outcome: CommandProcessOutcome {
                    cause: CommandProcessCause::Exited,
                    exit_code: Some(0),
                    stdout: long_stdout.clone(),
                    stdout_truncated: true,
                    stderr: long_stderr.clone(),
                    stderr_truncated: true,
                },
                cleanup_verified: true,
            }),
        );
        let runner = NativeCommandExecutionSurface::new(
            OutputFiles::new(&directory),
            capabilities_of(facts),
            identities_of(facts),
            port,
        );
        let CommandCall::Run(mut input) = run_call(native_identity(facts), as_task);
        input.max_output_bytes = long_stdout.len() as u64;
        let mut execution = admitted(facts, &CommandCall::Run(input), 40);
        execution.task_id = as_task.then(|| uuid(0x8500_0001, 40));
        let output_id = execution
            .task_id
            .clone()
            .unwrap_or_else(|| execution.execution_id.clone());
        let completion = start(&runner, execution).await.unwrap();
        let result = match &completion.outcome {
            ExecutionOutcome::Completed { result, .. } if as_task => {
                serde_json::to_value(result).unwrap()
            }
            ExecutionOutcome::SynchronousCompleted { result, .. } if !as_task => result.clone(),
            _ => panic!("command returned the wrong settlement type"),
        };
        let stdout = result["stdout"].as_str().unwrap();
        let (head, tail) = stdout.split_once("\n...\n").unwrap();
        assert_eq!(head.len(), 32_768);
        assert_eq!(tail.len(), 32_768);
        assert!(head.bytes().all(|byte| byte == b'a'));
        assert!(tail.bytes().all(|byte| byte == b'z'));
        assert!(result["stderr"].as_str().unwrap().contains("\n...\n"));
        assert_eq!(result["stdout_truncated"], true);
        assert_eq!(result["stderr_truncated"], true);
        let stdout_path = std::path::Path::new(result["stdout_path"].as_str().unwrap());
        let stderr_path = std::path::Path::new(result["stderr_path"].as_str().unwrap());
        assert_eq!(
            stdout_path,
            directory
                .join("tmp")
                .join("outputs")
                .join(format!("{output_id}.stdout"))
        );
        assert_eq!(stderr_path, stdout_path.with_extension("stderr"));
        assert_eq!(std::fs::read(stdout_path).unwrap(), long_stdout);
        assert_eq!(std::fs::read(stderr_path).unwrap(), long_stderr);
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(completion.cleanup_verified);
    }

    // The encoder the APK surface produces and the decoder the Magisk surface consumes
    // agree on every terminal cause, so a forwarded settlement cannot change meaning.
    for (cause, exit_code) in [
        (CommandProcessCause::Exited, Some(17)),
        (CommandProcessCause::Timeout, None),
        (CommandProcessCause::Cancelled, None),
        (CommandProcessCause::OwnerLost, None),
    ] {
        let settlement = CommandProcessSettlement {
            outcome: CommandProcessOutcome {
                cause,
                exit_code,
                stdout: b"out".to_vec(),
                stdout_truncated: false,
                stderr: b"err".to_vec(),
                stderr_truncated: true,
            },
            cleanup_verified: true,
        };
        let encoded = AndroidCommandSettlement::encode(&settlement).unwrap();
        let decoded = AndroidCommandSettlement::decode(&encoded).unwrap();
        assert_eq!(decoded.outcome.cause, cause);
        assert_eq!(decoded.outcome.exit_code, exit_code);
        assert_eq!(decoded.outcome.stdout, b"out");
        assert_eq!(decoded.outcome.stderr, b"err");
        assert!(decoded.outcome.stderr_truncated);
        assert!(decoded.cleanup_verified);
        // Only a reaped process reports an exit code, and a frame the decoder cannot
        // trust is refused rather than defaulted.
        assert_eq!(
            decoded.outcome.exit_code.is_some(),
            cause == CommandProcessCause::Exited
        );
    }
    assert_eq!(command_settlement_bound_bytes(), 262_144);
    assert_eq!(RESERVE_FLOOR_BYTES, 16_384);
    let exact_process_request = CommandProcessRequest {
        run_as: RunAs::Root,
        program: "/system/bin/sh".to_owned(),
        arguments: vec!["-c".to_owned(), "id".to_owned()],
        cwd: Some("/".to_owned()),
        stdin: Some(b"input".to_vec()),
        timeout_ms: 1_000,
        max_output_bytes: 1_024,
    };
    assert!(validate_command_process_request(&exact_process_request, RunAs::Root).is_ok());
    for invalid in [
        CommandProcessRequest {
            run_as: RunAs::App,
            ..exact_process_request.clone()
        },
        CommandProcessRequest {
            program: "/system/bin/id".to_owned(),
            ..exact_process_request.clone()
        },
        CommandProcessRequest {
            arguments: vec!["id".to_owned()],
            ..exact_process_request.clone()
        },
        CommandProcessRequest {
            stdin: Some(vec![0xff]),
            ..exact_process_request.clone()
        },
        CommandProcessRequest {
            timeout_ms: 3_600_001,
            ..exact_process_request.clone()
        },
        CommandProcessRequest {
            max_output_bytes: 1,
            ..exact_process_request.clone()
        },
    ] {
        assert_eq!(
            validate_command_process_request(&invalid, RunAs::Root)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
    }
    for malformed in [
        &b"{\"cause\":\"teleported\"}"[..],
        &b"{\"cause\":\"exited\",\"unexpected\":1}"[..],
        &b"not json"[..],
    ] {
        assert_eq!(
            AndroidCommandSettlement::decode(malformed)
                .unwrap_err()
                .code,
            ErrorCode::IoError
        );
    }
}

#[tokio::test]
async fn i8_cmd_g04_cleanup_uncertainty_is_explicit_for_sync_and_task_results() {
    let facts = magisk_facts(MAGISK_INSTANCE);
    let make_core = || {
        let capabilities = capabilities_of(facts);
        let executions = FakeExecutions::default();
        let host =
            FakeHostControl::new(RecoveryProof::Clean).with_capabilities(capabilities.clone());
        (
            RuntimeCore::new(
                FakePersistence::default(),
                FakeArtifacts::default(),
                executions.clone(),
                capabilities,
                host,
            ),
            executions,
        )
    };
    let completion = |outcome| ExecutionCompletion {
        fence: capability(facts).fence,
        capability_generation: facts.host_generation,
        outcome,
        cleanup_verified: false,
    };

    let (core, executions) = make_core();
    executions.push(Ok(completion(ExecutionOutcome::SynchronousCompleted {
        result: serde_json::json!({"state": "completed"}),
        encoded_bytes: 64,
    })));
    let sync_error = core
        .run_synchronous(
            SynchronousAdmission {
                request_id: uuid(0x8700_0000, 1),
                payload_sha256: "11".repeat(32),
                execution_id: uuid(0x8700_0000, 2),
                operation: "command.run".to_owned(),
                route: ExecutorRequest::Command(RunAs::Root),
                payload: ExecutionPayload::CommandCall(run_call(RunAs::Root, false)),
                settlement_bound_bytes: RESERVE_FLOOR_BYTES,
                now_ms: 1,
            },
            "2026-09-13T00:00:00.000Z".to_owned(),
            1,
        )
        .await
        .unwrap_err();
    assert_eq!(sync_error.code, ErrorCode::IoError);
    assert_eq!(
        serde_json::to_value(&sync_error).unwrap()["details"]["cleanup_unverified"],
        true
    );

    let (core, executions) = make_core();
    let task_id = uuid(0x8700_0000, 3);
    core.admit_task(TaskAdmission {
        request_id: uuid(0x8700_0000, 4),
        payload_sha256: "22".repeat(32),
        task_id: task_id.clone(),
        execution_id: uuid(0x8700_0000, 5),
        tool: contract::MotherTool::Command,
        action: "run".to_owned(),
        route: ExecutorRequest::Command(RunAs::Root),
        payload: ExecutionPayload::CommandCall(run_call(RunAs::Root, true)),
        created_at: "2026-09-13T00:00:00.000Z".to_owned(),
        settlement_bound_bytes: RESERVE_FLOOR_BYTES,
        now_ms: 2,
    })
    .await
    .unwrap();
    executions.push(Ok(completion(ExecutionOutcome::Failed {
        error: contract::PublicError {
            code: ErrorCode::ExecutionFailed,
            operation: "command.run".to_owned(),
            retryable: false,
            message: None,
            capability: None,
            details: None,
        },
        encoded_bytes: 64,
    })));
    let task = core
        .run_task(&task_id, "2026-09-13T00:00:01.000Z".to_owned(), 3)
        .await
        .unwrap();
    assert_eq!(task.state, contract::TaskState::Interrupted);
    let task_error = task.error.unwrap();
    assert_eq!(task_error.code, ErrorCode::IoError);
    assert_eq!(
        serde_json::to_value(task_error).unwrap()["details"]["cleanup_unverified"],
        true
    );
}

/// A failure below the Runtime reaches the caller with the step that failed and the system's
/// own error, and unprovable cleanup keeps them beside its own marker.
#[tokio::test]
async fn i8_cmd_g04_failures_carry_their_step_and_system_error() {
    let facts = magisk_facts(MAGISK_INSTANCE);
    let os_error = std::io::Error::from_raw_os_error(2).to_string();
    for (cleanup_verified, code) in [
        (true, ErrorCode::ExecutionFailed),
        (false, ErrorCode::IoError),
    ] {
        let capabilities = capabilities_of(facts);
        let executions = FakeExecutions::default();
        let host =
            FakeHostControl::new(RecoveryProof::Clean).with_capabilities(capabilities.clone());
        let core = RuntimeCore::new(
            FakePersistence::default(),
            FakeArtifacts::default(),
            executions.clone(),
            capabilities,
            host,
        );
        let mut cause = DomainError::os(
            ErrorCode::ExecutionFailed,
            "cannot launch the execution guard",
            &std::io::Error::from_raw_os_error(2),
        );
        cause.peer_reason = Some("cannot create command pipe".to_owned());
        executions.push(Err(ExecutionFailure {
            error: cause,
            cleanup_verified,
        }));
        let error = core
            .run_synchronous(
                SynchronousAdmission {
                    request_id: uuid(0x8710_0000, 1),
                    payload_sha256: "33".repeat(32),
                    execution_id: uuid(0x8710_0000, 2),
                    operation: "command.run".to_owned(),
                    route: ExecutorRequest::Command(RunAs::Root),
                    payload: ExecutionPayload::CommandCall(run_call(RunAs::Root, false)),
                    settlement_bound_bytes: RESERVE_FLOOR_BYTES,
                    now_ms: 1,
                },
                "2026-09-13T00:00:00.000Z".to_owned(),
                1,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
        let details = &serde_json::to_value(&error).unwrap()["details"];
        assert_eq!(details["reason"], "cannot launch the execution guard");
        assert_eq!(details["os_error"], os_error.as_str());
        assert_eq!(details["peer_reason"], "cannot create command pipe");
        assert_eq!(
            details.get("cleanup_unverified").is_some(),
            !cleanup_verified
        );
    }
}

#[test]
fn i8_cmd_published_input_limits_are_the_enforced_ones() {
    let schema = serde_json::to_value(schemars::schema_for!(contract::CommandRunInput)).unwrap();
    let described = |field: &str| {
        schema["properties"][field]["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(described("command").contains(&format!(
        "at most {} bytes",
        runtime::COMMAND_MAX_COMMAND_BYTES
    )));
    assert!(
        described("cwd").contains(&format!("at most {} bytes", runtime::COMMAND_MAX_CWD_BYTES))
    );
    assert!(described("stdin").contains(&format!(
        "at most {} bytes",
        runtime::COMMAND_MAX_STDIN_BYTES
    )));
}
