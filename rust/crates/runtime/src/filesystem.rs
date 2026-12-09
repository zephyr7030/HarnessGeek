use crate::{
    AdmittedExecution, ArtifactPort, CapabilityPort, ExecutionCancelOutcome, ExecutionCompletion,
    ExecutionFailure, ExecutionOutcome, ExecutionPayload, ExecutionPort, HostControlPort,
    LocalExecutionClaims, PersistencePort, PortFuture, ProviderToken, RuntimeCore,
    SynchronousAdmission, TaskAdmission, TaskAdmissionResult, UI_ENVELOPE_LIMIT_BYTES,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use contract::{
    DataEncoding, ErrorCode, FileEntry, FileTarget, FileTargetType, FileType,
    FilesystemDownloadInput, FilesystemDownloadResult, FilesystemInspectInput,
    FilesystemInspectResult, FilesystemManageInput, FilesystemManageResult, FilesystemReadInput,
    FilesystemReadResult, FilesystemWriteInput, FilesystemWriteResult, ManageOperation, MotherTool,
    Replacement, RequestId, TaskAccepted, True, UuidV4,
};
use domain::DomainError;
use domain::{AdmittedExecutor, ExecutorRequest, FilesystemRoute, resolve_executor};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    cmp::min,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const MAX_INLINE_ENVELOPE_OVERHEAD: usize = 1_024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub enum FilesystemExecutionResult {
    Synchronous(serde_json::Value),
    Task(contract::TaskTerminalResult),
}

pub async fn handle_filesystem_public<P, A, E, C, H>(
    core: &RuntimeCore<P, A, E, C, H>,
    request_id: RequestId,
    payload_sha256: String,
    call: contract::FilesystemCall,
    timestamp: String,
    now_ms: u64,
) -> Result<serde_json::Value, crate::ToolFailure>
where
    P: PersistencePort + 'static,
    A: ArtifactPort + Clone + 'static,
    E: ExecutionPort + 'static,
    C: CapabilityPort + 'static,
    H: HostControlPort + 'static,
{
    let capability = core.capability_snapshot()?;
    let route = filesystem_executor_request(&capability, &call)?;
    let action = filesystem_action(&call);
    let execution_id = new_uuid()?;
    let payload = ExecutionPayload::FilesystemCall(call.clone());
    if is_filesystem_task(&call) {
        let task_id = new_uuid()?;
        let admission = core
            .admit_task(TaskAdmission {
                request_id,
                payload_sha256,
                task_id: task_id.clone(),
                execution_id,
                tool: MotherTool::Filesystem,
                action: action.to_owned(),
                route,
                payload,
                created_at: timestamp.clone(),
                settlement_bound_bytes: filesystem_settlement_bound_bytes(),
                now_ms,
            })
            .await?;
        let admitted_task_id = match admission {
            TaskAdmissionResult::Admitted(snapshot) => {
                let core = core.clone();
                let running_id = snapshot.task_id.clone();
                let started_at = timestamp.clone();
                tokio::spawn(async move {
                    let _ = core.run_task(&running_id, started_at, now_ms).await;
                });
                snapshot.task_id
            }
            TaskAdmissionResult::Replay(snapshot) => snapshot.task_id,
        };
        serde_json::to_value(TaskAccepted {
            task_id: admitted_task_id,
        })
        .map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "Task result encoding failed").into()
        })
    } else {
        core.run_synchronous(
            SynchronousAdmission {
                request_id,
                payload_sha256,
                execution_id,
                operation: format!("filesystem.{action}"),
                route,
                payload,
                settlement_bound_bytes: filesystem_settlement_bound_bytes(),
                now_ms,
            },
            timestamp,
            now_ms,
        )
        .await
        .map_err(crate::ToolFailure::Settled)
    }
}

/// An inline read or listing may fill the S-CONTRACT-002 frame, so one admitted filesystem call
/// reserves that frame for its settlement rather than the store's floor.
pub const fn filesystem_settlement_bound_bytes() -> u64 {
    UI_ENVELOPE_LIMIT_BYTES as u64
}

fn filesystem_action(call: &contract::FilesystemCall) -> &'static str {
    match call {
        contract::FilesystemCall::Inspect(_) => "inspect",
        contract::FilesystemCall::Read(_) => "read",
        contract::FilesystemCall::Write(_) => "write",
        contract::FilesystemCall::Manage(_) => "manage",
        contract::FilesystemCall::Download(_) => "download",
    }
}

fn is_filesystem_task(call: &contract::FilesystemCall) -> bool {
    matches!(call, contract::FilesystemCall::Download(_))
}

fn new_uuid() -> Result<UuidV4, DomainError> {
    UuidV4::parse(uuid::Uuid::new_v4().to_string())
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "UUID generation failed"))
}

#[derive(Debug)]
pub struct FilesystemFrameworkSource {
    pub file: File,
    pub total_size: Option<u64>,
}

/// Serves `content://` targets. An implementation that starts processes records any cleanup it
/// cannot verify on [claim].
pub trait FilesystemFrameworkPort: Send + Sync {
    fn inspect(
        &self,
        execution: &AdmittedExecution,
        input: FilesystemInspectInput,
        claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemInspectResult, DomainError>;

    fn open_read(
        &self,
        execution: &AdmittedExecution,
        target: &FileTarget,
        claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemFrameworkSource, DomainError>;
}

/// The read-only descriptor role the authenticated Android framework surface returns
/// for one content stream. The role is the canonical wire label declared by the daemon
/// descriptor vocabulary, so one companion result carries it end to end.
pub const CONTENT_READ_ROLE: &str = "content";

/// One typed result the Android execution bridge returned for an already-admitted
/// primitive, with the descriptors whose ownership transferred with it.
#[derive(Debug)]
pub struct AndroidPrimitiveResult {
    pub payload: Vec<u8>,
    pub descriptors: Vec<(String, File)>,
}

/// The transport that carries one already-admitted S-ANDROID-001 typed primitive
/// request to whichever Android surface owns it, per S-HANDOFF-014. The APK-hosted
/// surface dispatches in process; the Magisk host dispatches over the authenticated
/// companion channel. Both reach the same port implementation below.
pub trait AndroidExecutionDispatch: Send + Sync {
    fn dispatch(
        &self,
        primitive: &str,
        payload: &[u8],
        execution: &AdmittedExecution,
    ) -> Result<AndroidPrimitiveResult, DomainError>;
}

#[derive(Clone, Copy, Default)]
pub struct UnavailableFilesystemFrameworkPort;

impl FilesystemFrameworkPort for UnavailableFilesystemFrameworkPort {
    fn inspect(
        &self,
        _execution: &AdmittedExecution,
        _input: FilesystemInspectInput,
        _claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemInspectResult, DomainError> {
        Err(DomainError::new(
            ErrorCode::CapabilityUnavailable,
            "Android framework filesystem adapter is unavailable",
        ))
    }

    fn open_read(
        &self,
        _execution: &AdmittedExecution,
        _target: &FileTarget,
        _claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemFrameworkSource, DomainError> {
        Err(DomainError::new(
            ErrorCode::CapabilityUnavailable,
            "Android framework filesystem adapter is unavailable",
        ))
    }
}

/// The one S-AUTH-FS-001 Android framework filesystem port over an
/// `AndroidExecutionDispatch`. The admitted request, its encoding and the verification
/// of what came back are identical on both hosts, so only the transport below differs.
#[derive(Clone)]
pub struct AndroidFrameworkFilesystemPort<D> {
    dispatch: D,
}

impl<D> AndroidFrameworkFilesystemPort<D> {
    pub const fn new(dispatch: D) -> Self {
        Self { dispatch }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentReadMetadata {
    #[serde(default)]
    total_size: Option<u64>,
}

impl<D: AndroidExecutionDispatch> FilesystemFrameworkPort for AndroidFrameworkFilesystemPort<D> {
    fn inspect(
        &self,
        execution: &AdmittedExecution,
        input: FilesystemInspectInput,
        _claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemInspectResult, DomainError> {
        let payload = serde_json::to_vec(&input).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "content inspect encoding failed")
        })?;
        let result = self
            .dispatch
            .dispatch("ContentInspect", &payload, execution)?;
        if !result.descriptors.is_empty() {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "content inspect returned unexpected descriptors",
            ));
        }
        let inspected: FilesystemInspectResult =
            serde_json::from_slice(&result.payload).map_err(|_| {
                DomainError::new(ErrorCode::IoError, "content inspect result is invalid")
            })?;
        if inspected.target != input.target {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "content inspect returned a different target",
            ));
        }
        Ok(inspected)
    }

    fn open_read(
        &self,
        execution: &AdmittedExecution,
        target: &FileTarget,
        _claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemFrameworkSource, DomainError> {
        let payload = serde_json::to_vec(target).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "content target encoding failed")
        })?;
        let mut result = self
            .dispatch
            .dispatch("ContentOpenRead", &payload, execution)?;
        if result.descriptors.len() != 1 || result.descriptors[0].0 != CONTENT_READ_ROLE {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "content read returned an invalid descriptor set",
            ));
        }
        let metadata: ContentReadMetadata =
            serde_json::from_slice(&result.payload).map_err(|_| {
                DomainError::new(ErrorCode::IoError, "content read metadata is invalid")
            })?;
        let (_, file) = result.descriptors.remove(0);
        verify_read_only(&file)?;
        Ok(FilesystemFrameworkSource {
            file,
            total_size: metadata.total_size,
        })
    }
}

#[cfg(unix)]
fn verify_read_only(file: &File) -> Result<(), DomainError> {
    let flags = rustix::fs::fcntl_getfl(file)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "content read descriptor is invalid"))?;
    if flags & rustix::fs::OFlags::ACCMODE != rustix::fs::OFlags::RDONLY {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "content read descriptor is not read-only",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_read_only(_file: &File) -> Result<(), DomainError> {
    Err(DomainError::new(
        ErrorCode::CapabilityUnavailable,
        "Android framework filesystem adapter is unavailable",
    ))
}

pub fn resolve_filesystem_executor(
    capability: &crate::CapabilitySnapshot,
    call: &contract::FilesystemCall,
) -> Result<AdmittedExecutor, DomainError> {
    let request = filesystem_executor_request(capability, call)?;
    resolve_executor(
        capability.context.host,
        capability.fence.clone(),
        capability.resolver_facts,
        request,
    )
}

fn filesystem_executor_request(
    capability: &crate::CapabilitySnapshot,
    call: &contract::FilesystemCall,
) -> Result<ExecutorRequest, DomainError> {
    if capability.context.readiness != contract::RuntimeReadiness::Ready {
        return Err(DomainError::new(
            ErrorCode::CapabilityUnavailable,
            "Runtime is not ready for filesystem execution",
        ));
    }
    let (route, target_type) = filesystem_route(call)?;
    let request = ExecutorRequest::Filesystem { route, target_type };
    resolve_executor(
        capability.context.host,
        capability.fence.clone(),
        capability.resolver_facts,
        request,
    )?;
    Ok(request)
}

fn filesystem_route(
    call: &contract::FilesystemCall,
) -> Result<(FilesystemRoute, FileTargetType), DomainError> {
    use contract::FilesystemCall;
    let (route, targets): (FilesystemRoute, Vec<&FileTarget>) = match call {
        FilesystemCall::Inspect(input) => (FilesystemRoute::InspectOrRead, vec![&input.target]),
        FilesystemCall::Read(input) => (FilesystemRoute::InspectOrRead, vec![&input.target]),
        FilesystemCall::Write(input) => {
            let target = match input {
                FilesystemWriteInput::Create { target, .. }
                | FilesystemWriteInput::Replace { target, .. }
                | FilesystemWriteInput::Edit { target, .. } => target,
            };
            (FilesystemRoute::Mutation, vec![target])
        }
        FilesystemCall::Manage(input) => match input {
            FilesystemManageInput::Mkdir { target, .. }
            | FilesystemManageInput::Delete { target, .. } => {
                (FilesystemRoute::Mutation, vec![target])
            }
            FilesystemManageInput::Copy {
                source,
                destination,
                ..
            }
            | FilesystemManageInput::Move {
                source,
                destination,
                ..
            } => (FilesystemRoute::Mutation, vec![source, destination]),
        },
        FilesystemCall::Download(input) => (FilesystemRoute::Mutation, vec![&input.destination]),
    };
    let target_type = targets
        .first()
        .map_or(FileTargetType::Path, |target| target.target_type);
    if targets
        .iter()
        .any(|target| target.target_type != target_type)
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "filesystem action cannot cross path and content providers",
        ));
    }
    if target_type == FileTargetType::ContentUri
        && (!matches!(call, FilesystemCall::Inspect(_) | FilesystemCall::Read(_)))
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "content URI supports only inspect and read in protocol v1",
        ));
    }
    Ok((route, target_type))
}

pub struct FilesystemKernel;

#[derive(Clone)]
pub struct NativeFilesystemExecutionSurface<C, F = UnavailableFilesystemFrameworkPort> {
    canonical_base: PathBuf,
    capabilities: C,
    provider: ProviderToken,
    framework: F,
    claims: LocalExecutionClaims,
}

impl<C> NativeFilesystemExecutionSurface<C, UnavailableFilesystemFrameworkPort> {
    pub fn new(canonical_base: PathBuf, capabilities: C, provider: ProviderToken) -> Self {
        Self {
            canonical_base,
            capabilities,
            provider,
            framework: UnavailableFilesystemFrameworkPort,
            claims: LocalExecutionClaims::default(),
        }
    }
}

impl<C, F> NativeFilesystemExecutionSurface<C, F> {
    pub fn with_framework<N>(self, framework: N) -> NativeFilesystemExecutionSurface<C, N> {
        NativeFilesystemExecutionSurface {
            canonical_base: self.canonical_base,
            capabilities: self.capabilities,
            provider: self.provider,
            framework,
            claims: self.claims,
        }
    }
}

impl<C, F> ExecutionPort for NativeFilesystemExecutionSurface<C, F>
where
    C: CapabilityPort + Clone + 'static,
    F: FilesystemFrameworkPort + Clone + 'static,
{
    fn claim_and_start<'a>(
        &'a self,
        execution: AdmittedExecution,
    ) -> PortFuture<'a, Result<ExecutionCompletion, ExecutionFailure>> {
        let claim = match self.claims.claim(execution.execution_id.clone()) {
            Ok(claim) => claim,
            Err(error) => {
                return Box::pin(async move {
                    Err(ExecutionFailure {
                        error,
                        cleanup_verified: true,
                    })
                });
            }
        };
        let claims = self.claims.clone();
        let canonical_base = self.canonical_base.clone();
        let capabilities = self.capabilities.clone();
        let native_provider = self.provider;
        let framework = self.framework.clone();
        Box::pin(async move {
            let result = execute_filesystem(
                canonical_base,
                capabilities,
                native_provider,
                framework,
                &execution,
                &claim,
            )
            .await;
            let cleanup_verified = match &result {
                Ok(completion) => completion.cleanup_verified,
                Err(failure) => failure.cleanup_verified,
            };
            claims.finish(&claim, cleanup_verified);
            result
        })
    }

    fn cancel<'a>(
        &'a self,
        execution_id: &'a contract::UuidV4,
    ) -> PortFuture<'a, Result<ExecutionCancelOutcome, DomainError>> {
        Box::pin(self.claims.cancel(execution_id))
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_filesystem<C, F>(
    canonical_base: PathBuf,
    capabilities: C,
    native_provider: ProviderToken,
    framework: F,
    execution: &AdmittedExecution,
    claim: &crate::LocalExecutionClaim,
) -> Result<ExecutionCompletion, ExecutionFailure>
where
    C: CapabilityPort,
    F: FilesystemFrameworkPort,
{
    let call = match &execution.payload {
        ExecutionPayload::FilesystemCall(call) => call.clone(),
        _ => {
            return Err(execution_failure(
                ErrorCode::Unsupported,
                "native filesystem surface received a non-filesystem request",
                true,
            ));
        }
    };
    if execution.executor.provider != native_provider {
        return Err(execution_failure(
            ErrorCode::StaleAuthority,
            "filesystem execution provider does not match its host surface",
            true,
        ));
    }
    let current = capabilities.current().map_err(|error| ExecutionFailure {
        error,
        cleanup_verified: true,
    })?;
    if !filesystem_executor_is_current(&current, execution, execution.executor.provider) {
        return Err(execution_failure(
            ErrorCode::StaleAuthority,
            "filesystem executor fence or generation is stale",
            true,
        ));
    }
    claim.checkpoint().map_err(|error| ExecutionFailure {
        error,
        cleanup_verified: true,
    })?;
    let task_temp = execution
        .task_id
        .as_ref()
        .map(|task_id| canonical_base.join("tmp").join(task_id.as_str()));
    let kernel = FilesystemKernel;
    let operation = filesystem_call_operation(&call);
    let execution_result = if targets_content_uri(&call) {
        execute_framework_filesystem(&kernel, &framework, execution, call, claim)
    } else {
        kernel
            .execute_claimed(call, task_temp.as_deref(), claim)
            .await
    };
    let cleanup_verified =
        cleanup_task_temp(task_temp.as_deref()).is_ok() && claim.cleanup_is_verified();
    let result = (|| -> Result<ExecutionOutcome, DomainError> {
        match execution_result {
            Ok(FilesystemExecutionResult::Synchronous(result)) if execution.task_id.is_none() => {
                let encoded_bytes = encoded_len(&result)?;
                Ok(ExecutionOutcome::SynchronousCompleted {
                    result,
                    encoded_bytes,
                })
            }
            Ok(FilesystemExecutionResult::Task(result)) if execution.task_id.is_some() => {
                let encoded_bytes = encoded_len(&result)?;
                Ok(ExecutionOutcome::Completed {
                    result,
                    encoded_bytes,
                })
            }
            Ok(_) => Err(DomainError::new(
                ErrorCode::InternalError,
                "filesystem result kind does not match its admission",
            )),
            Err(error) if error.code == ErrorCode::Cancelled => Ok(ExecutionOutcome::Cancelled {
                error: contract::PublicError {
                    code: ErrorCode::Cancelled,
                    operation,
                    retryable: false,
                    message: None,
                    capability: None,
                    details: None,
                },
                encoded_bytes: crate::RESERVE_FLOOR_BYTES,
            }),
            Err(error) => Err(error),
        }
    })();
    match result {
        Ok(outcome) => Ok(ExecutionCompletion {
            fence: execution_fence(execution),
            capability_generation: execution.executor.capability_generation,
            outcome,
            cleanup_verified,
        }),
        Err(error) => Err(ExecutionFailure {
            error,
            cleanup_verified,
        }),
    }
}

fn filesystem_executor_is_current(
    current: &crate::CapabilitySnapshot,
    execution: &AdmittedExecution,
    provider: ProviderToken,
) -> bool {
    let fence = &execution.executor.fence;
    if current.context.readiness != contract::RuntimeReadiness::Ready
        || current.context.host != execution.executor.host
        || current.fence.runtime_epoch != fence.runtime_epoch
        || current.fence.host_generation != fence.host_generation
        || current.fence.runtime_instance_id != fence.runtime_instance_id
    {
        return false;
    }
    match provider {
        ProviderToken::MagiskNative => {
            current.context.host == contract::RuntimeHost::MagiskBackend
                && current.resolver_facts.magisk_native == contract::CapabilityState::Available
                && execution.executor.capability_generation
                    == current.resolver_facts.generations.magisk_native
        }
        ProviderToken::MagiskFramework => false,
    }
}

fn execute_framework_filesystem<F>(
    kernel: &FilesystemKernel,
    framework: &F,
    execution: &AdmittedExecution,
    call: contract::FilesystemCall,
    claim: &crate::LocalExecutionClaim,
) -> Result<FilesystemExecutionResult, DomainError>
where
    F: FilesystemFrameworkPort,
{
    cancellation_checkpoint(Some(claim))?;
    let result = match call {
        contract::FilesystemCall::Inspect(input) => {
            validate_inspect_input(&input)?;
            require_content_uri(&input.target)?;
            serde_json::to_value(framework.inspect(execution, input, claim)?)
        }
        contract::FilesystemCall::Read(input) => {
            require_content_uri(&input.target)?;
            let source = framework.open_read(execution, &input.target, claim)?;
            cancellation_checkpoint(Some(claim))?;
            serde_json::to_value(kernel.read_opened(input, source.file, source.total_size)?)
        }
        _ => {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "Android framework supports only content inspect and read",
            ));
        }
    }
    .map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "filesystem result encoding failed",
        )
    })?;
    Ok(FilesystemExecutionResult::Synchronous(result))
}

fn execution_fence(execution: &AdmittedExecution) -> domain::AdmissionFence {
    domain::AdmissionFence {
        runtime_epoch: execution.executor.fence.runtime_epoch.clone(),
        host_generation: execution.executor.fence.host_generation,
        runtime_instance_id: execution.executor.fence.runtime_instance_id.clone(),
    }
}

fn filesystem_call_operation(call: &contract::FilesystemCall) -> String {
    let action = match call {
        contract::FilesystemCall::Inspect(_) => "inspect",
        contract::FilesystemCall::Read(_) => "read",
        contract::FilesystemCall::Write(_) => "write",
        contract::FilesystemCall::Manage(_) => "manage",
        contract::FilesystemCall::Download(_) => "download",
    };
    format!("filesystem.{action}")
}

fn encoded_len(value: &impl serde::Serialize) -> Result<u64, DomainError> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len() as u64)
        .map_err(|_| {
            DomainError::new(
                ErrorCode::InternalError,
                "filesystem result encoding failed",
            )
        })
}

fn execution_failure(
    code: ErrorCode,
    message: &'static str,
    cleanup_verified: bool,
) -> ExecutionFailure {
    ExecutionFailure {
        error: DomainError::new(code, message),
        cleanup_verified,
    }
}

fn cleanup_task_temp(task_temp: Option<&Path>) -> Result<(), DomainError> {
    let Some(task_temp) = task_temp else {
        return Ok(());
    };
    match fs::remove_dir_all(task_temp) {
        Ok(()) => sync_directory(
            task_temp
                .parent()
                .ok_or_else(|| DomainError::invalid("Task temp has no parent"))?,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(fs_error(error)),
    }
}

impl FilesystemKernel {
    pub async fn execute(
        &self,
        call: contract::FilesystemCall,
        temporary_directory: Option<&Path>,
    ) -> Result<FilesystemExecutionResult, DomainError> {
        self.execute_inner(call, temporary_directory, None).await
    }

    pub async fn execute_claimed(
        &self,
        call: contract::FilesystemCall,
        temporary_directory: Option<&Path>,
        claim: &crate::LocalExecutionClaim,
    ) -> Result<FilesystemExecutionResult, DomainError> {
        self.execute_inner(call, temporary_directory, Some(claim))
            .await
    }

    async fn execute_inner(
        &self,
        call: contract::FilesystemCall,
        temporary_directory: Option<&Path>,
        claim: Option<&crate::LocalExecutionClaim>,
    ) -> Result<FilesystemExecutionResult, DomainError> {
        cancellation_checkpoint(claim)?;
        match call {
            contract::FilesystemCall::Inspect(input) => synchronous_result(self.inspect(input)?),
            contract::FilesystemCall::Read(input) => synchronous_result(self.read(input)?),
            contract::FilesystemCall::Write(input) => synchronous_result(self.write(input)?),
            contract::FilesystemCall::Manage(input) => synchronous_result(self.manage(input)?),
            contract::FilesystemCall::Download(input) => {
                let temporary = temporary_directory.ok_or_else(|| {
                    DomainError::new(
                        ErrorCode::InternalError,
                        "filesystem Task has no temp owner",
                    )
                })?;
                self.download_inner(input, temporary, claim)
                    .await
                    .map(contract::TaskTerminalResult::FilesystemDownload)
                    .map(FilesystemExecutionResult::Task)
            }
        }
    }

    pub fn inspect(
        &self,
        input: FilesystemInspectInput,
    ) -> Result<FilesystemInspectResult, DomainError> {
        require_path(&input.target)?;
        validate_inspect_input(&input)?;
        let path = normalize_absolute_path(&input.target.value)?;
        let metadata = fs::symlink_metadata(&path).map_err(fs_error)?;
        let target_type = file_type(&metadata);
        let (entries, truncated) = if target_type == FileType::Directory {
            let mut entries = Vec::new();
            let mut truncated = false;
            inspect_directory(
                &path,
                Path::new(""),
                1,
                input.max_depth,
                input.recursive,
                input.max_entries as usize,
                &mut entries,
                &mut truncated,
            )?;
            (Some(entries), Some(truncated))
        } else {
            (None, None)
        };
        Ok(FilesystemInspectResult {
            target: input.target,
            target_type,
            size: regular_size(&metadata),
            modified_at: modified_at(&metadata),
            entries,
            truncated,
        })
    }

    pub fn read(&self, input: FilesystemReadInput) -> Result<FilesystemReadResult, DomainError> {
        validate_read_input(&input)?;
        require_path(&input.target)?;
        let path = normalize_absolute_path(&input.target.value)?;
        let file = OpenOptions::new().read(true).open(path).map_err(fs_error)?;
        let metadata = file.metadata().map_err(fs_error)?;
        if metadata.is_dir() {
            return Err(DomainError::invalid(
                "filesystem.read source is a directory",
            ));
        }
        self.read_from_reader(input, Box::new(file), regular_size(&metadata))
    }

    pub fn read_opened(
        &self,
        input: FilesystemReadInput,
        file: File,
        total_size: Option<u64>,
    ) -> Result<FilesystemReadResult, DomainError> {
        validate_read_input(&input)?;
        require_content_uri(&input.target)?;
        self.read_from_reader(input, Box::new(file), total_size)
    }

    fn read_from_reader(
        &self,
        input: FilesystemReadInput,
        mut reader: Box<dyn ReadSeek>,
        total_size: Option<u64>,
    ) -> Result<FilesystemReadResult, DomainError> {
        if reader.seek(SeekFrom::Start(input.offset)).is_err() {
            let mut skipped = 0_u64;
            let mut buffer = [0_u8; 8_192];
            while skipped < input.offset {
                let remaining = input.offset - skipped;
                let requested = min(remaining, buffer.len() as u64) as usize;
                let read = reader.read(&mut buffer[..requested]).map_err(fs_error)?;
                if read == 0 {
                    break;
                }
                skipped += read as u64;
            }
        }
        let budget = UI_ENVELOPE_LIMIT_BYTES - MAX_INLINE_ENVELOPE_OVERHEAD;
        let inline_limit = match input.encoding {
            DataEncoding::Utf8 => budget,
            DataEncoding::Base64 => budget / 4 * 3,
        };
        let capacity = min(input.max_bytes as usize, inline_limit);
        let mut selected = Vec::with_capacity(capacity + 1);
        reader
            .take((capacity + 1) as u64)
            .read_to_end(&mut selected)
            .map_err(fs_error)?;
        let observed_bytes = selected.len();
        selected.truncate(capacity);
        let (data, size) = match input.encoding {
            DataEncoding::Base64 => (BASE64.encode(&selected), selected.len()),
            DataEncoding::Utf8 => {
                let text = match std::str::from_utf8(&selected) {
                    Ok(text) => text,
                    Err(error) if error.error_len().is_none() && observed_bytes > capacity => {
                        std::str::from_utf8(&selected[..error.valid_up_to()])
                            .expect("valid UTF-8 prefix")
                    }
                    Err(_) => {
                        return Err(DomainError::invalid(
                            "filesystem.read requires UTF-8 at the requested offset; use base64 for arbitrary bytes",
                        ));
                    }
                };
                let page = crate::output_files::json_string_prefix(text, capacity, budget);
                (page.to_owned(), page.len())
            }
        };
        if size == 0 && observed_bytes != 0 {
            return Err(DomainError::invalid(
                "filesystem.read max_bytes is too small for the next UTF-8 character",
            ));
        }
        let returned_bytes = size as u64;
        let end = input
            .offset
            .checked_add(returned_bytes)
            .ok_or_else(|| DomainError::invalid("filesystem.read offset overflow"))?;
        let truncated = size < observed_bytes || total_size.is_some_and(|size| end < size);
        let next_offset = (truncated && size != 0).then_some(end);
        Ok(FilesystemReadResult {
            data,
            returned_bytes,
            total_size,
            truncated: next_offset.is_some(),
            next_offset,
            sha256: (input.offset == 0 && !truncated).then(|| sha256(&selected[..size])),
        })
    }

    pub fn write(&self, input: FilesystemWriteInput) -> Result<FilesystemWriteResult, DomainError> {
        let (target, bytes, create) = match input {
            FilesystemWriteInput::Create {
                target,
                content,
                encoding,
            } => (target, decode_content(&content, encoding)?, true),
            FilesystemWriteInput::Replace {
                target,
                content,
                encoding,
            } => (target, decode_content(&content, encoding)?, false),
            FilesystemWriteInput::Edit {
                target,
                replacements,
            } => {
                require_path(&target)?;
                let path = normalize_absolute_path(&target.value)?;
                reject_virtual_mutation(&path)?;
                let original = fs::read_to_string(&path).map_err(fs_error)?;
                let edited = apply_replacements(&original, &replacements)?;
                (target, edited.into_bytes(), false)
            }
        };
        require_path(&target)?;
        let path = normalize_absolute_path(&target.value)?;
        reject_virtual_mutation(&path)?;
        atomic_regular_write(&path, &bytes, create)?;
        let verified = fs::read(&path).map_err(fs_error)?;
        if verified != bytes {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "filesystem.write postcondition failed",
            ));
        }
        Ok(FilesystemWriteResult {
            bytes_written: bytes.len() as u64,
            sha256: Some(sha256(&bytes)),
        })
    }

    pub fn manage(
        &self,
        input: FilesystemManageInput,
    ) -> Result<FilesystemManageResult, DomainError> {
        match input {
            FilesystemManageInput::Mkdir { target, parents } => {
                require_path(&target)?;
                let path = normalize_absolute_path(&target.value)?;
                if parents {
                    fs::create_dir_all(&path).map_err(fs_error)?;
                } else {
                    fs::create_dir(&path).map_err(fs_error)?;
                }
                if !path.is_dir() {
                    return Err(postcondition_error());
                }
                sync_parent(&path)?;
                Ok(FilesystemManageResult {
                    operation: ManageOperation::Mkdir,
                    completed: True,
                    target: Some(target),
                    source: None,
                    destination: None,
                })
            }
            FilesystemManageInput::Copy {
                source,
                destination,
                recursive,
                overwrite,
            } => {
                let (source_path, destination_path) = path_pair(&source, &destination)?;
                reject_self_destination(&source_path, &destination_path)?;
                copy_path(&source_path, &destination_path, recursive, overwrite)?;
                if !path_exists_no_follow(&destination_path)? {
                    return Err(postcondition_error());
                }
                Ok(FilesystemManageResult {
                    operation: ManageOperation::Copy,
                    completed: True,
                    target: None,
                    source: Some(source),
                    destination: Some(destination),
                })
            }
            FilesystemManageInput::Move {
                source,
                destination,
                recursive,
                overwrite,
            } => {
                let (source_path, destination_path) = path_pair(&source, &destination)?;
                reject_self_destination(&source_path, &destination_path)?;
                let source_metadata = fs::symlink_metadata(&source_path).map_err(fs_error)?;
                if source_metadata.is_dir() && !recursive {
                    return Err(DomainError::new(
                        ErrorCode::NotEmpty,
                        "recursive move is required for a directory",
                    ));
                }
                if path_exists_no_follow(&destination_path)? && !overwrite {
                    return Err(DomainError::new(
                        ErrorCode::AlreadyExists,
                        "filesystem destination already exists",
                    ));
                }
                publish_renamed_path(&source_path, &destination_path, overwrite)?;
                if path_exists_no_follow(&source_path)?
                    || !path_exists_no_follow(&destination_path)?
                {
                    return Err(postcondition_error());
                }
                Ok(FilesystemManageResult {
                    operation: ManageOperation::Move,
                    completed: True,
                    target: None,
                    source: Some(source),
                    destination: Some(destination),
                })
            }
            FilesystemManageInput::Delete { target, recursive } => {
                require_path(&target)?;
                let path = normalize_absolute_path(&target.value)?;
                remove_path(&path, recursive)?;
                sync_parent(&path)?;
                if fs::symlink_metadata(&path).is_ok() {
                    return Err(postcondition_error());
                }
                Ok(FilesystemManageResult {
                    operation: ManageOperation::Delete,
                    completed: True,
                    target: Some(target),
                    source: None,
                    destination: None,
                })
            }
        }
    }

    pub async fn download(
        &self,
        input: FilesystemDownloadInput,
        temporary_directory: &Path,
    ) -> Result<FilesystemDownloadResult, DomainError> {
        self.download_inner(input, temporary_directory, None).await
    }

    async fn download_inner(
        &self,
        input: FilesystemDownloadInput,
        temporary_directory: &Path,
        claim: Option<&crate::LocalExecutionClaim>,
    ) -> Result<FilesystemDownloadResult, DomainError> {
        cancellation_checkpoint(claim)?;
        require_path(&input.destination)?;
        let destination_path = normalize_absolute_path(&input.destination.value)?;
        existing_parent(&destination_path)?;
        if destination_path.exists() && !input.overwrite {
            return Err(DomainError::new(
                ErrorCode::AlreadyExists,
                "download destination already exists",
            ));
        }
        fs::create_dir_all(temporary_directory).map_err(fs_error)?;
        let temporary = temporary_directory.join("download.part");
        let _ = fs::remove_file(&temporary);
        let outcome = async {
            let (size, digest) =
                download_to_temporary(&input.url, input.timeout_ms, &temporary, claim).await?;
            publish_with_claim(claim, || {
                publish_file(&temporary, &destination_path, input.overwrite)
            })?;
            let metadata = fs::metadata(&destination_path).map_err(fs_error)?;
            if metadata.len() != size {
                return Err(postcondition_error());
            }
            Ok(FilesystemDownloadResult {
                destination: input.destination,
                size,
                sha256: digest,
            })
        }
        .await;
        if outcome.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        outcome
    }
}

async fn download_to_temporary(
    url: &str,
    timeout_ms: u64,
    temporary: &Path,
    claim: Option<&crate::LocalExecutionClaim>,
) -> Result<(u64, String), DomainError> {
    if !(1_000..=3_600_000).contains(&timeout_ms) {
        return Err(DomainError::invalid("download timeout is out of bounds"));
    }
    let url =
        reqwest::Url::parse(url).map_err(|_| DomainError::invalid("download URL is invalid"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "download URL scheme is unsupported",
        ));
    }
    // S-NET-002: a download carries the Runtime's one pinned Rustls configuration. reqwest's
    // default policy is the platform verifier, which refuses genuine public chains and needs a
    // JVM on Android, so neither Runtime host may fall back to it.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(timeout_ms))
        .tls_backend_preconfigured(crate::network_tls_client_config().as_ref().clone())
        .build()
        .map_err(download_error)?;
    let mut current_url = url;
    let mut redirects = 0_u8;
    let mut response = loop {
        cancellation_checkpoint(claim)?;
        let response = client
            .get(current_url.clone())
            .send()
            .await
            .map_err(download_error)?;
        if !response.status().is_redirection() {
            break response;
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| DomainError::new(ErrorCode::IoError, "download redirect is invalid"))?;
        let next = current_url
            .join(location)
            .map_err(|_| DomainError::new(ErrorCode::IoError, "download redirect is invalid"))?;
        if !matches!(next.scheme(), "http" | "https") {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "download redirect URL scheme is unsupported",
            ));
        }
        if response.url() == &next {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "download redirect loop detected",
            ));
        }
        if redirects == 10 {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "download redirect limit exceeded",
            ));
        }
        redirects += 1;
        current_url = next;
    };
    if !response.status().is_success() {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "download HTTP status is not successful",
        ));
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)
        .map_err(fs_error)?;
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    while let Some(chunk) = response.chunk().await.map_err(download_error)? {
        cancellation_checkpoint(claim)?;
        size = size
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "download size overflow"))?;
        output.write_all(&chunk).map_err(fs_error)?;
        digest.update(&chunk);
    }
    output.sync_all().map_err(fs_error)?;
    Ok((
        size,
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    ))
}

fn synchronous_result<T: serde::Serialize>(
    result: T,
) -> Result<FilesystemExecutionResult, DomainError> {
    serde_json::to_value(result)
        .map(FilesystemExecutionResult::Synchronous)
        .map_err(|_| {
            DomainError::new(
                ErrorCode::InternalError,
                "filesystem result encoding failed",
            )
        })
}

fn cancellation_checkpoint(claim: Option<&crate::LocalExecutionClaim>) -> Result<(), DomainError> {
    claim.map_or(Ok(()), crate::LocalExecutionClaim::checkpoint)
}

fn validate_inspect_input(input: &FilesystemInspectInput) -> Result<(), DomainError> {
    if !(1..=5_000).contains(&input.max_entries)
        || !(1..=16).contains(&input.max_depth)
        || (!input.recursive && input.max_depth != 1)
    {
        return Err(DomainError::invalid(
            "filesystem.inspect input is out of bounds",
        ));
    }
    Ok(())
}

fn validate_read_input(input: &FilesystemReadInput) -> Result<(), DomainError> {
    if !(1..=1_048_576).contains(&input.max_bytes) {
        return Err(DomainError::invalid(
            "filesystem.read input is out of bounds",
        ));
    }
    Ok(())
}

fn publish_with_claim<T>(
    claim: Option<&crate::LocalExecutionClaim>,
    publication: impl FnOnce() -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    match claim {
        Some(claim) => claim.publish(publication),
        None => publication(),
    }
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

fn require_path(target: &FileTarget) -> Result<(), DomainError> {
    if target.target_type == FileTargetType::Path {
        Ok(())
    } else {
        Err(DomainError::new(
            ErrorCode::Unsupported,
            "content URI requires the Android framework filesystem adapter",
        ))
    }
}

fn targets_content_uri(call: &contract::FilesystemCall) -> bool {
    match call {
        contract::FilesystemCall::Inspect(input) => {
            input.target.target_type == FileTargetType::ContentUri
        }
        contract::FilesystemCall::Read(input) => {
            input.target.target_type == FileTargetType::ContentUri
        }
        _ => false,
    }
}

fn require_content_uri(target: &FileTarget) -> Result<(), DomainError> {
    if target.target_type != FileTargetType::ContentUri || !target.value.starts_with("content://") {
        return Err(DomainError::invalid(
            "Android framework filesystem target is not a content URI",
        ));
    }
    Ok(())
}

pub fn normalize_absolute_path(value: &str) -> Result<PathBuf, DomainError> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return Err(DomainError::invalid("path is empty or contains NUL"));
    }
    let path = Path::new(value);
    if !path.is_absolute() || value.len() > 4_096 {
        return Err(DomainError::invalid("path must be a bounded absolute path"));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Path::new(std::path::MAIN_SEPARATOR_STR)),
            Component::Normal(value) => normalized.push(value),
            Component::CurDir | Component::ParentDir => {
                return Err(DomainError::invalid("path contains an invalid component"));
            }
        }
    }
    Ok(normalized)
}

#[allow(clippy::too_many_arguments)]
fn inspect_directory(
    root: &Path,
    relative: &Path,
    depth: u32,
    max_depth: u32,
    recursive: bool,
    limit: usize,
    output: &mut Vec<FileEntry>,
    truncated: &mut bool,
) -> Result<(), DomainError> {
    let mut children = fs::read_dir(root.join(relative))
        .map_err(fs_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(fs_error)?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        if output.len() == limit {
            *truncated = true;
            break;
        }
        let child_relative = relative.join(child.file_name());
        let metadata = fs::symlink_metadata(child.path()).map_err(fs_error)?;
        let entry_type = file_type(&metadata);
        output.push(FileEntry {
            name: child_relative.to_string_lossy().replace('\\', "/"),
            entry_type,
            size: regular_size(&metadata),
            modified_at: modified_at(&metadata),
        });
        if recursive && depth < max_depth && entry_type == FileType::Directory {
            inspect_directory(
                root,
                &child_relative,
                depth + 1,
                max_depth,
                recursive,
                limit,
                output,
                truncated,
            )?;
        }
        if *truncated {
            break;
        }
    }
    Ok(())
}

fn file_type(metadata: &fs::Metadata) -> FileType {
    let kind = metadata.file_type();
    if kind.is_symlink() {
        FileType::Symlink
    } else if kind.is_file() {
        FileType::File
    } else if kind.is_dir() {
        FileType::Directory
    } else {
        FileType::Other
    }
}

fn regular_size(metadata: &fs::Metadata) -> Option<u64> {
    metadata.file_type().is_file().then_some(metadata.len())
}

fn modified_at(metadata: &fs::Metadata) -> Option<String> {
    let timestamp: chrono::DateTime<chrono::Utc> =
        chrono::DateTime::from(metadata.modified().ok()?);
    Some(timestamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn decode_content(content: &str, encoding: DataEncoding) -> Result<Vec<u8>, DomainError> {
    match encoding {
        DataEncoding::Utf8 => Ok(content.as_bytes().to_vec()),
        DataEncoding::Base64 => BASE64
            .decode(content)
            .map_err(|_| DomainError::invalid("filesystem content is not canonical base64")),
    }
}

fn apply_replacements(original: &str, replacements: &[Replacement]) -> Result<String, DomainError> {
    if replacements.is_empty() || replacements.len() > 100 {
        return Err(DomainError::invalid("edit replacement count is invalid"));
    }
    let mut matches = Vec::with_capacity(replacements.len());
    for replacement in replacements {
        if replacement.old.is_empty() {
            return Err(DomainError::invalid("edit match must not be empty"));
        }
        let positions = original
            .match_indices(&replacement.old)
            .map(|(offset, _)| offset)
            .collect::<Vec<_>>();
        if positions.len() != 1 {
            return Err(DomainError::invalid(
                "edit match must occur exactly once in original content",
            ));
        }
        matches.push((
            positions[0],
            positions[0] + replacement.old.len(),
            replacement.new.as_str(),
        ));
    }
    matches.sort_by_key(|value| value.0);
    if matches.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(DomainError::invalid("edit replacements overlap"));
    }
    let mut output = String::with_capacity(original.len());
    let mut cursor = 0;
    for (start, end, replacement) in matches {
        output.push_str(&original[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&original[cursor..]);
    Ok(output)
}

fn atomic_regular_write(path: &Path, bytes: &[u8], create: bool) -> Result<(), DomainError> {
    let parent = existing_parent(path)?;
    let existing = match fs::symlink_metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(fs_error(error)),
    };
    match (&existing, create) {
        (Some(_), true) => {
            return Err(DomainError::new(
                ErrorCode::AlreadyExists,
                "filesystem target already exists",
            ));
        }
        (None, false) => {
            return Err(DomainError::new(
                ErrorCode::NotFound,
                "filesystem target does not exist",
            ));
        }
        (Some(metadata), false) if !metadata.file_type().is_file() => {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "filesystem target is not a regular file",
            ));
        }
        _ => {}
    }
    let temporary = temporary_sibling(path)?;
    let write_result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(fs_error)?;
        file.write_all(bytes).map_err(fs_error)?;
        if let Some(metadata) = &existing {
            preserve_metadata(path, &file, metadata)?;
        }
        file.sync_all().map_err(fs_error)?;
        drop(file);
        if create {
            publish_new_path(&temporary, path)?;
        } else {
            fs::rename(&temporary, path).map_err(fs_error)?;
        }
        sync_directory(&parent)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

#[cfg(unix)]
fn preserve_metadata(
    source: &Path,
    target: &File,
    metadata: &fs::Metadata,
) -> Result<(), DomainError> {
    use rustix::fs::{Gid, Mode, Uid, fchmod, fchown};
    use std::os::unix::fs::MetadataExt;
    fchown(
        target,
        Some(Uid::from_raw(metadata.uid())),
        Some(Gid::from_raw(metadata.gid())),
    )
    .map_err(rustix_fs_error)?;
    fchmod(target, Mode::from_raw_mode(metadata.mode() & 0o7777)).map_err(rustix_fs_error)?;
    #[cfg(any(target_os = "android", target_os = "linux"))]
    copy_selinux_context(source, target)?;
    Ok(())
}

#[cfg(not(unix))]
fn preserve_metadata(
    _source: &Path,
    target: &File,
    metadata: &fs::Metadata,
) -> Result<(), DomainError> {
    target
        .set_permissions(metadata.permissions())
        .map_err(fs_error)
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn copy_selinux_context(source: &Path, target: &File) -> Result<(), DomainError> {
    use rustix::{
        fs::{XattrFlags, fsetxattr, getxattr},
        io::Errno,
    };
    let mut value = vec![0_u8; 4_096];
    let length = match getxattr(source, "security.selinux", &mut value) {
        Ok(length) => length,
        Err(Errno::NODATA | Errno::NOTSUP) => return Ok(()),
        Err(error) => return Err(rustix_fs_error(error)),
    };
    value.truncate(length);
    match fsetxattr(target, "security.selinux", &value, XattrFlags::empty()) {
        Ok(()) => Ok(()),
        // A filesystem that cannot store a label — shared storage is the one on this device —
        // has none to set: the file carries the mount's own label, exactly as every other file
        // there does. Any other refusal is a real one.
        Err(Errno::NOTSUP) => Ok(()),
        Err(error) => Err(rustix_fs_error(error)),
    }
}

fn existing_parent(path: &Path) -> Result<PathBuf, DomainError> {
    let parent = path
        .parent()
        .ok_or_else(|| DomainError::invalid("filesystem target has no parent"))?;
    if !parent.is_dir() {
        return Err(DomainError::new(
            ErrorCode::NotFound,
            "filesystem parent does not exist",
        ));
    }
    Ok(parent.to_path_buf())
}

fn temporary_sibling(path: &Path) -> Result<PathBuf, DomainError> {
    let parent = existing_parent(path)?;
    let name = path
        .file_name()
        .ok_or_else(|| DomainError::invalid("filesystem target has no name"))?
        .to_string_lossy();
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    Ok(parent.join(format!(
        ".{name}.harnessgeek-{}-{sequence}.tmp",
        std::process::id()
    )))
}

fn reject_virtual_mutation(path: &Path) -> Result<(), DomainError> {
    #[cfg(unix)]
    if path.starts_with("/proc") || path.starts_with("/sys") {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "virtual filesystem mutation has no atomic regular-file semantics",
        ));
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn path_pair(
    source: &FileTarget,
    destination: &FileTarget,
) -> Result<(PathBuf, PathBuf), DomainError> {
    require_path(source)?;
    require_path(destination)?;
    Ok((
        normalize_absolute_path(&source.value)?,
        normalize_absolute_path(&destination.value)?,
    ))
}

fn reject_self_destination(source: &Path, destination: &Path) -> Result<(), DomainError> {
    if destination == source || destination.starts_with(source) {
        Err(DomainError::invalid(
            "filesystem destination cannot be the source or its descendant",
        ))
    } else {
        Ok(())
    }
}

fn copy_path(
    source: &Path,
    destination: &Path,
    recursive: bool,
    overwrite: bool,
) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(source).map_err(fs_error)?;
    let destination_metadata = match fs::symlink_metadata(destination) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(fs_error(error)),
    };
    let destination_exists = destination_metadata.is_some();
    if destination_exists && !overwrite {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "filesystem destination already exists",
        ));
    }
    if destination_metadata
        .as_ref()
        .is_some_and(|metadata| metadata.is_dir())
        && !fs::symlink_metadata(source).map_err(fs_error)?.is_dir()
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "filesystem replacement cannot implicitly remove a directory",
        ));
    }
    if metadata.file_type().is_symlink() {
        let publication = temporary_sibling(destination)?;
        create_symlink(
            &fs::read_link(source).map_err(fs_error)?,
            &publication,
            source,
        )?;
        if let Err(error) = publish_renamed_path(&publication, destination, overwrite) {
            let _ = remove_path(&publication, true);
            return Err(error);
        }
    } else if metadata.is_dir() {
        if !recursive {
            return Err(DomainError::new(
                ErrorCode::NotEmpty,
                "recursive copy is required for a directory",
            ));
        }
        let publication = temporary_sibling(destination)?;
        let copied = (|| {
            fs::create_dir(&publication).map_err(fs_error)?;
            copy_directory_contents(source, &publication)?;
            publish_renamed_path(&publication, destination, overwrite)
        })();
        if copied.is_err() {
            let _ = remove_path(&publication, true);
        }
        copied?;
    } else if metadata.is_file() {
        let mut source_file = File::open(source).map_err(fs_error)?;
        if !source_file.metadata().map_err(fs_error)?.is_file() {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "filesystem copy source descriptor is not a regular file",
            ));
        }
        publish_file_from_reader(&mut source_file, destination, overwrite)?;
    } else {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "special filesystem entry cannot be copied",
        ));
    }
    sync_parent(destination)
}

fn copy_directory_contents(source: &Path, destination: &Path) -> Result<(), DomainError> {
    let mut children = fs::read_dir(source)
        .map_err(fs_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(fs_error)?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let source = child.path();
        let destination = destination.join(child.file_name());
        let metadata = fs::symlink_metadata(&source).map_err(fs_error)?;
        if metadata.file_type().is_symlink() {
            create_symlink(
                &fs::read_link(&source).map_err(fs_error)?,
                &destination,
                &source,
            )?;
        } else if metadata.is_dir() {
            fs::create_dir(&destination).map_err(fs_error)?;
            copy_directory_contents(&source, &destination)?;
        } else if metadata.is_file() {
            fs::copy(&source, &destination).map_err(fs_error)?;
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&destination)
                .and_then(|file| file.sync_all())
                .map_err(fs_error)?;
        } else {
            return Err(DomainError::new(
                ErrorCode::Unsupported,
                "special filesystem entry cannot be copied",
            ));
        }
    }
    sync_directory(destination)
}

fn remove_path(path: &Path, recursive: bool) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(path).map_err(fs_error)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        if recursive {
            fs::remove_dir_all(path).map_err(fs_error)
        } else {
            fs::remove_dir(path).map_err(|error| {
                if matches!(error.kind(), std::io::ErrorKind::DirectoryNotEmpty) {
                    DomainError::new(ErrorCode::NotEmpty, "filesystem directory is not empty")
                } else {
                    fs_error(error)
                }
            })
        }
    } else {
        fs::remove_file(path).map_err(fs_error)
    }
}

fn path_exists_no_follow(path: &Path) -> Result<bool, DomainError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(fs_error(error)),
    }
}

#[cfg(unix)]
fn create_symlink(target: &Path, destination: &Path, _source: &Path) -> Result<(), DomainError> {
    std::os::unix::fs::symlink(target, destination).map_err(fs_error)
}

#[cfg(windows)]
fn create_symlink(target: &Path, destination: &Path, source: &Path) -> Result<(), DomainError> {
    if fs::metadata(source).is_ok_and(|metadata| metadata.is_dir()) {
        std::os::windows::fs::symlink_dir(target, destination).map_err(fs_error)
    } else {
        std::os::windows::fs::symlink_file(target, destination).map_err(fs_error)
    }
}

fn publish_file(temporary: &Path, destination: &Path, overwrite: bool) -> Result<(), DomainError> {
    let mut input = File::open(temporary).map_err(fs_error)?;
    publish_file_from_reader(&mut input, destination, overwrite)?;
    fs::remove_file(temporary).map_err(fs_error)
}

fn publish_file_from_reader<R: Read>(
    input: &mut R,
    destination: &Path,
    overwrite: bool,
) -> Result<u64, DomainError> {
    let parent = existing_parent(destination)?;
    let existing = match fs::symlink_metadata(destination) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(fs_error(error)),
    };
    if existing.is_some() && !overwrite {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "filesystem destination already exists",
        ));
    }
    if existing
        .as_ref()
        .is_some_and(|metadata| !metadata.file_type().is_file())
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "filesystem file publication cannot replace a non-file",
        ));
    }
    let publication = temporary_sibling(destination)?;
    let outcome = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&publication)
            .map_err(fs_error)?;
        let written = std::io::copy(input, &mut output).map_err(fs_error)?;
        if let Some(metadata) = &existing {
            preserve_metadata(destination, &output, metadata)?;
        }
        output.sync_all().map_err(fs_error)?;
        drop(output);
        if existing.is_some() {
            fs::rename(&publication, destination).map_err(fs_error)?;
        } else {
            publish_new_path(&publication, destination)?;
        }
        sync_directory(&parent)?;
        Ok(written)
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&publication);
    }
    outcome
}

#[cfg(unix)]
fn publish_new_path(temporary: &Path, destination: &Path) -> Result<(), DomainError> {
    use rustix::{
        fs::{CWD, RenameFlags, renameat_with},
        io::Errno,
    };

    renameat_with(CWD, temporary, CWD, destination, RenameFlags::NOREPLACE).map_err(|error| {
        if matches!(error, Errno::XDEV | Errno::NOTSUP | Errno::NOSYS) {
            DomainError::new(
                ErrorCode::Unsupported,
                "filesystem destination does not support exclusive publication",
            )
        } else if error == Errno::EXIST {
            DomainError::new(
                ErrorCode::AlreadyExists,
                "filesystem destination already exists",
            )
        } else {
            rustix_fs_error(error)
        }
    })
}

#[cfg(not(unix))]
fn publish_new_path(temporary: &Path, destination: &Path) -> Result<(), DomainError> {
    fs::hard_link(temporary, destination).map_err(fs_error)?;
    fs::remove_file(temporary).map_err(fs_error)
}

#[cfg(unix)]
fn publish_renamed_path(
    source: &Path,
    destination: &Path,
    overwrite: bool,
) -> Result<(), DomainError> {
    use rustix::{
        fs::{CWD, RenameFlags, renameat_with},
        io::Errno,
    };

    let destination_metadata = match fs::symlink_metadata(destination) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(fs_error(error)),
    };
    let destination_exists = destination_metadata.is_some();
    if destination_exists && !overwrite {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "filesystem destination already exists",
        ));
    }
    if destination_metadata
        .as_ref()
        .is_some_and(|metadata| metadata.is_dir())
        && !fs::symlink_metadata(source).map_err(fs_error)?.is_dir()
    {
        return Err(DomainError::new(
            ErrorCode::Unsupported,
            "filesystem replacement cannot implicitly remove a directory",
        ));
    }
    let flags = if destination_exists {
        RenameFlags::EXCHANGE
    } else {
        RenameFlags::NOREPLACE
    };
    renameat_with(CWD, source, CWD, destination, flags).map_err(|error| {
        if error == Errno::XDEV {
            DomainError::new(
                ErrorCode::Unsupported,
                "filesystem source and destination are on different filesystems",
            )
        } else if matches!(error, Errno::NOTSUP | Errno::NOSYS)
            // FUSE — shared storage is the one on this device — answers an exchange with EINVAL:
            // what it cannot provide there is the exchange, not the rename.
            || (destination_exists && error == Errno::INVAL)
        {
            DomainError::new(
                ErrorCode::Unsupported,
                "filesystem destination does not support atomic publication",
            )
        } else if error == Errno::EXIST {
            DomainError::new(
                ErrorCode::AlreadyExists,
                "filesystem destination already exists",
            )
        } else {
            rustix_fs_error(error)
        }
    })?;
    if let Some(expected) = &destination_metadata {
        let displaced = fs::symlink_metadata(source);
        if !matches!(
            displaced.as_ref(),
            Ok(metadata) if (metadata.dev(), metadata.ino()) == (expected.dev(), expected.ino())
        ) {
            let rollback = renameat_with(CWD, source, CWD, destination, RenameFlags::EXCHANGE)
                .map_err(rustix_fs_error)
                .and_then(|()| sync_parent(source))
                .and_then(|()| sync_parent(destination));
            return if rollback.is_ok() {
                Err(DomainError::new(
                    ErrorCode::IoError,
                    "filesystem destination changed before publication",
                ))
            } else {
                Err(DomainError::new(
                    ErrorCode::IoError,
                    "filesystem replacement identity check and rollback failed",
                ))
            };
        }
    }
    if destination_exists && let Err(cleanup_error) = remove_path(source, true) {
        let rollback = renameat_with(CWD, source, CWD, destination, RenameFlags::EXCHANGE);
        return if rollback.is_ok() {
            Err(cleanup_error)
        } else {
            Err(DomainError::new(
                ErrorCode::IoError,
                "filesystem replacement cleanup and rollback failed",
            ))
        };
    }
    sync_parent(source)?;
    sync_parent(destination)
}

#[cfg(not(unix))]
fn publish_renamed_path(
    source: &Path,
    destination: &Path,
    overwrite: bool,
) -> Result<(), DomainError> {
    if path_exists_no_follow(destination)? {
        return Err(DomainError::new(
            if overwrite {
                ErrorCode::Unsupported
            } else {
                ErrorCode::AlreadyExists
            },
            "filesystem destination does not support atomic replacement",
        ));
    }
    fs::rename(source, destination).map_err(fs_error)?;
    sync_parent(source)?;
    sync_parent(destination)
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn fs_error(error: std::io::Error) -> DomainError {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        std::io::ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
        std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        std::io::ErrorKind::DirectoryNotEmpty => ErrorCode::NotEmpty,
        _ => ErrorCode::IoError,
    };
    DomainError::new(code, "filesystem operation failed")
}

#[cfg(unix)]
fn rustix_fs_error(error: rustix::io::Errno) -> DomainError {
    fs_error(error.into())
}

fn download_error(error: reqwest::Error) -> DomainError {
    if error.is_timeout() {
        DomainError::new(ErrorCode::Timeout, "download timed out")
    } else {
        DomainError::new(ErrorCode::IoError, "download transport failed")
    }
}

fn postcondition_error() -> DomainError {
    DomainError::new(
        ErrorCode::IoError,
        "filesystem operation postcondition was not established",
    )
}

fn sync_parent(path: &Path) -> Result<(), DomainError> {
    path.parent().map_or(Ok(()), sync_directory)
}

fn sync_directory(path: &Path) -> Result<(), DomainError> {
    #[cfg(unix)]
    {
        File::open(path)
            .and_then(|directory| directory.sync_all())
            .map_err(fs_error)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}
