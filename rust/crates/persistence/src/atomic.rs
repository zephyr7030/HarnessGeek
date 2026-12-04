use crate::{
    CanonicalState, FileLock, RuntimeLive, RuntimeOwner, RuntimeResetIntent, WriterFence, io_error,
    sync_directory, validate_artifact_record, validate_reset_owner,
};
use contract::{ErrorCode, RuntimeHost};
use domain::DomainError;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

pub const STORE_LIMIT_BYTES: usize = 8 * 1024 * 1024;

/// The S-UI-017 maintenance blocker observed from the canonical files alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaintenanceBlocker {
    None,
    OwnerCorrupt,
    StoreCorrupt,
}

impl MaintenanceBlocker {
    pub const fn token(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OwnerCorrupt => "owner_corrupt",
            Self::StoreCorrupt => "store_corrupt",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitPhase {
    LockWait,
    Parse,
    DomainMutation,
    Serialize,
    TempWriteFsync,
    RenameDirectoryFsync,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommitInstrumentation {
    pub lock_wait_ns: u128,
    pub parse_ns: u128,
    pub domain_mutation_ns: u128,
    pub serialize_ns: u128,
    pub temp_write_fsync_ns: u128,
    pub rename_directory_fsync_ns: u128,
    pub total_ns: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrashPoint {
    BeforeTempCreate,
    AfterTempFsync,
    AfterRename,
}

#[derive(Clone, Debug)]
pub struct StateStore {
    base: PathBuf,
}

pub(crate) struct StateSnapshot {
    pub(crate) state: CanonicalState,
    pub(crate) bytes: u64,
}

pub struct LifetimeLease {
    base: PathBuf,
    live: RuntimeLive,
    prior: Option<RuntimeLive>,
    // Shared by all readers and writers of this lifetime. Only durable writes replace it.
    snapshot: Mutex<Option<Arc<StateSnapshot>>>,
    _lock: FileLock,
}

impl LifetimeLease {
    pub fn live(&self) -> &RuntimeLive {
        &self.live
    }

    /// Whether the instance that held the store before this one ran in an earlier boot, so no
    /// process it started can still exist. Unknown counts as no.
    pub fn prior_boot_ended(&self) -> bool {
        self.prior
            .as_ref()
            .is_some_and(|prior| prior.boot_id != self.live.boot_id)
    }

    /// Whether this is the first Runtime instance of this boot: none ran before it since the
    /// device started. `runtime.ready` belongs to this activation alone.
    pub fn first_in_boot(&self) -> bool {
        self.prior
            .as_ref()
            .is_none_or(|prior| prior.boot_id != self.live.boot_id)
    }
}

impl StateStore {
    pub fn new(base: PathBuf) -> Self {
        Self { base }
    }

    pub(crate) fn base_path(&self) -> &Path {
        &self.base
    }

    pub fn initialize(
        &self,
        owner: &RuntimeOwner,
        state: &CanonicalState,
    ) -> Result<(), DomainError> {
        if owner.schema_version != 1 || owner.host_generation == 0 {
            return Err(DomainError::invalid("initial runtime owner is invalid"));
        }
        let state_bytes = serde_json::to_vec(state).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "store serialization failed")
        })?;
        validate_state(state, state_bytes.len())?;
        fs::create_dir_all(&self.base)
            .map_err(|error| io_error("create store base", &self.base, error))?;
        write_new_json(&self.base.join("runtime-owner.json"), owner)?;
        write_new_json(&self.base.join("runtime-state.json"), state)?;
        open_lock_file(&self.base.join("runtime-live.lock"))?;
        open_lock_file(&self.base.join("runtime-state.lock"))?;
        sync_directory(&self.base)
    }

    pub fn read_owner(&self) -> Result<RuntimeOwner, DomainError> {
        let owner: RuntimeOwner = read_json(&self.base.join("runtime-owner.json"))?;
        if owner.schema_version != 1 || owner.host_generation == 0 {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "runtime owner is corrupt",
            ));
        }
        Ok(owner)
    }

    pub fn record_reset_intent(
        &self,
        lease: &LifetimeLease,
        intent: &RuntimeResetIntent,
        synchronous_work_absent: bool,
        cleanup_verified: bool,
    ) -> Result<(), DomainError> {
        if !synchronous_work_absent || !cleanup_verified {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "reset requires zero live work and verified cleanup",
            ));
        }
        self.validate_lease(lease)?;
        let owner = self.read_owner()?;
        let state = self.load(lease)?;
        let automation_work = state.automation_executions.iter().any(|execution| {
            matches!(
                execution.summary.state,
                contract::AutomationExecutionState::Queued
                    | contract::AutomationExecutionState::Running
            )
        });
        if state.tasks.iter().any(|task| {
            matches!(
                task.state,
                contract::TaskState::Created
                    | contract::TaskState::Queued
                    | contract::TaskState::Running
            )
        }) || automation_work
            || !state.reservations.is_empty()
            || intent.schema_version != 1
            || intent.runtime_epoch != owner.runtime_epoch
            || intent.source_host_generation != owner.host_generation
            || intent.target_host != owner.host
            || intent.target_host_generation
                != intent
                    .source_host_generation
                    .checked_add(1)
                    .ok_or_else(|| {
                        DomainError::new(ErrorCode::ResourceLimit, "host generation exhausted")
                    })?
        {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "reset intent does not match zero-work owner state",
            ));
        }
        write_new_json(&self.base.join("runtime-reset-intent.json"), intent)?;
        sync_directory(&self.base)
    }

    pub fn acquire_lifetime(&self, live: RuntimeLive) -> Result<LifetimeLease, DomainError> {
        let lock =
            FileLock::try_acquire(&self.base.join("runtime-live.lock"))?.ok_or_else(|| {
                DomainError::new(
                    ErrorCode::HostTransitionPending,
                    "another Runtime instance still holds the live lock",
                )
            })?;
        let owner: RuntimeOwner = read_json(&self.base.join("runtime-owner.json"))?;
        let prior = read_optional_json::<RuntimeLive>(&self.base.join("runtime-live.json"))
            .ok()
            .flatten();
        if self.base.join("runtime-reset-intent.json").exists() {
            return Err(DomainError::new(
                ErrorCode::HostTransitionPending,
                "Runtime reset is pending",
            ));
        }
        let fence = WriterFence {
            runtime_epoch: live.runtime_epoch.clone(),
            host: live.host,
            host_generation: live.host_generation,
            runtime_instance_id: live.runtime_instance_id.clone(),
        };
        if !fence.matches(&owner, &live) {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "live identity does not match runtime owner",
            ));
        }
        atomic_replace_json(&self.base, "runtime-live.json", &live)?;
        Ok(LifetimeLease {
            base: self.base.clone(),
            live,
            prior,
            snapshot: Mutex::new(None),
            _lock: lock,
        })
    }

    pub fn load(&self, lease: &LifetimeLease) -> Result<CanonicalState, DomainError> {
        self.load_measured(lease).map(|(state, _)| state)
    }

    /// The lifetime's canonical state and the measured size of its durable encoding.
    pub fn load_measured(
        &self,
        lease: &LifetimeLease,
    ) -> Result<(CanonicalState, u64), DomainError> {
        let snapshot = self.load_snapshot(lease)?;
        Ok((snapshot.state.clone(), snapshot.bytes))
    }

    pub(crate) fn load_snapshot(
        &self,
        lease: &LifetimeLease,
    ) -> Result<Arc<StateSnapshot>, DomainError> {
        let mut current = lease.snapshot.lock().map_err(|_| state_lock_error())?;
        self.validate_lease(lease)?;
        if let Some(snapshot) = &*current {
            return Ok(Arc::clone(snapshot));
        }
        let _file_lock = FileLock::acquire(&self.base.join("runtime-state.lock"))?;
        let snapshot = Arc::new(self.read_snapshot()?);
        *current = Some(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    fn read_snapshot(&self) -> Result<StateSnapshot, DomainError> {
        let path = self.base.join("runtime-state.json");
        let bytes = fs::read(&path).map_err(|error| io_error("read state", &path, error))?;
        Ok(StateSnapshot {
            state: decode_canonical_state(&bytes)?,
            bytes: bytes.len() as u64,
        })
    }

    pub fn recover_confirmed_reset(
        &self,
        cleanup_verified: bool,
    ) -> Result<RuntimeOwner, DomainError> {
        if !cleanup_verified {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "reset cannot bypass unverified cleanup",
            ));
        }
        let _lifetime_lock = FileLock::acquire(&self.base.join("runtime-live.lock"))?;
        let intent_path = self.base.join("runtime-reset-intent.json");
        let intent: RuntimeResetIntent = read_json(&intent_path)?;
        let owner: RuntimeOwner = read_json(&self.base.join("runtime-owner.json"))?;
        validate_reset_owner(&intent, &owner)?;
        let reset_trash = self.base.join("reset-trash").join(intent.reset_id.as_str());
        let artifacts = self.base.join("artifacts");
        let trashed_artifacts = reset_trash.join("artifacts");
        if artifacts.exists() {
            if trashed_artifacts.exists() {
                return Err(DomainError::new(
                    ErrorCode::IoError,
                    "reset artifact source and trash both exist",
                ));
            }
            fs::create_dir_all(&reset_trash)
                .map_err(|error| io_error("create reset trash", &reset_trash, error))?;
            fs::rename(&artifacts, &trashed_artifacts)
                .map_err(|error| io_error("move reset artifacts", &trashed_artifacts, error))?;
            sync_directory(&self.base)?;
            sync_directory(&reset_trash)?;
        }
        let owner = {
            let _state_lock = FileLock::acquire(&self.base.join("runtime-state.lock"))?;
            let recorded_intent: RuntimeResetIntent = read_json(&intent_path)?;
            if recorded_intent != intent {
                return Err(DomainError::new(
                    ErrorCode::StaleAuthority,
                    "reset intent changed during recovery",
                ));
            }
            let mut owner: RuntimeOwner = read_json(&self.base.join("runtime-owner.json"))?;
            let owner_state = validate_reset_owner(&intent, &owner)?;
            let empty_state = CanonicalState::default();
            let expected = serde_json::to_vec(&empty_state).map_err(|_| {
                DomainError::new(ErrorCode::InternalError, "reset store encoding failed")
            })?;
            let state_path = self.base.join("runtime-state.json");
            let current_state = match fs::read(&state_path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(io_error("read reset state", &state_path, error)),
            };
            if current_state.as_deref() != Some(expected.as_slice()) {
                atomic_replace_json(&self.base, "runtime-state.json", &empty_state)?;
            }
            if owner_state == crate::ResetOwnerState::Source {
                owner = RuntimeOwner {
                    schema_version: 1,
                    runtime_epoch: intent.runtime_epoch.clone(),
                    host: intent.target_host,
                    host_generation: intent.target_host_generation,
                };
                atomic_replace_json(&self.base, "runtime-owner.json", &owner)?;
            }
            owner
        };
        if reset_trash.exists() {
            fs::remove_dir_all(&reset_trash)
                .map_err(|error| io_error("remove reset trash", &reset_trash, error))?;
            if let Some(parent) = reset_trash.parent() {
                sync_directory(parent)?;
            }
        }
        fs::remove_file(&intent_path)
            .map_err(|error| io_error("remove reset intent", &intent_path, error))?;
        sync_directory(&self.base)?;
        Ok(owner)
    }

    /// Classifies an initialized canonical base for S-UI-017 without a lease or a Core. A base with
    /// neither owner nor state is uninitialized rather than corrupt; an unreadable file that exists
    /// is an I/O failure, never a guessed corruption.
    pub fn maintenance_blocker(&self) -> Result<MaintenanceBlocker, DomainError> {
        let owner_path = self.base.join("runtime-owner.json");
        let state_path = self.base.join("runtime-state.json");
        if !owner_path.exists() && !state_path.exists() {
            return Ok(MaintenanceBlocker::None);
        }
        let owner_valid = match fs::read(&owner_path) {
            Ok(bytes) => serde_json::from_slice::<RuntimeOwner>(&bytes)
                .is_ok_and(|owner| owner.schema_version == 1 && owner.host_generation != 0),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error("read owner", &owner_path, error)),
        };
        if !owner_valid {
            return Ok(MaintenanceBlocker::OwnerCorrupt);
        }
        let _state_lock = FileLock::acquire(&self.base.join("runtime-state.lock"))?;
        match fs::read(&state_path) {
            Ok(bytes) if decode_canonical_state(&bytes).is_ok() => Ok(MaintenanceBlocker::None),
            Ok(_) => Ok(MaintenanceBlocker::StoreCorrupt),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(MaintenanceBlocker::StoreCorrupt)
            }
            Err(error) => Err(io_error("read state", &state_path, error)),
        }
    }

    /// Records the S-UPD-006 reset intent for a store whose business JSON cannot be loaded. Owner,
    /// live lock and guard evidence alone establish the reset, and `recover_confirmed_reset` then
    /// completes it; a live Runtime instance or any pending intent refuses the reset.
    pub fn record_corrupt_store_reset_intent(
        &self,
        intent: &RuntimeResetIntent,
        cleanup_verified: bool,
    ) -> Result<(), DomainError> {
        if !cleanup_verified {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "reset cannot bypass unverified cleanup",
            ));
        }
        let _lifetime_lock = FileLock::try_acquire(&self.base.join("runtime-live.lock"))?
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::HostTransitionPending,
                    "a Runtime instance holds the live lock",
                )
            })?;
        self.refuse_pending_intents()?;
        if self.maintenance_blocker()? != MaintenanceBlocker::StoreCorrupt {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "the canonical store is not corrupt",
            ));
        }
        let owner = self.read_owner()?;
        if intent.runtime_epoch != owner.runtime_epoch
            || intent.source_host_generation != owner.host_generation
            || validate_reset_owner(intent, &owner)? != crate::ResetOwnerState::Source
        {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "reset intent does not start from the current owner",
            ));
        }
        write_new_json(&self.base.join("runtime-reset-intent.json"), intent)?;
        sync_directory(&self.base)
    }

    /// The S-AUTH-001 malformed-owner reset (S-UI-017): under the live lock it replaces only the
    /// owner with a fresh epoch at generation 1 of [host] and leaves the canonical store for
    /// ordinary interruption reconciliation.
    pub fn reset_malformed_owner(
        &self,
        runtime_epoch: contract::UuidV4,
        host: RuntimeHost,
        cleanup_verified: bool,
    ) -> Result<RuntimeOwner, DomainError> {
        if !cleanup_verified {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "reset cannot bypass unverified cleanup",
            ));
        }
        let _lifetime_lock = FileLock::try_acquire(&self.base.join("runtime-live.lock"))?
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::HostTransitionPending,
                    "a Runtime instance holds the live lock",
                )
            })?;
        self.refuse_pending_intents()?;
        if self.maintenance_blocker()? != MaintenanceBlocker::OwnerCorrupt {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "the runtime owner is not corrupt",
            ));
        }
        let owner = RuntimeOwner {
            schema_version: 1,
            runtime_epoch,
            host,
            host_generation: 1,
        };
        atomic_replace_json(&self.base, "runtime-owner.json", &owner)?;
        Ok(owner)
    }

    fn refuse_pending_intents(&self) -> Result<(), DomainError> {
        if self.base.join("runtime-reset-intent.json").exists() {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "a pending Runtime intent must be recovered first",
            ));
        }
        Ok(())
    }

    pub fn compare_and_commit<F>(
        &self,
        lease: &LifetimeLease,
        expected_revision: u64,
        mutate: F,
    ) -> Result<CommitInstrumentation, DomainError>
    where
        F: FnOnce(&mut CanonicalState) -> Result<(), DomainError>,
    {
        self.compare_and_commit_with_crash(lease, expected_revision, mutate, |_| false)
    }

    pub fn compare_and_commit_with_crash<F, C>(
        &self,
        lease: &LifetimeLease,
        expected_revision: u64,
        mutate: F,
        crash: C,
    ) -> Result<CommitInstrumentation, DomainError>
    where
        F: FnOnce(&mut CanonicalState) -> Result<(), DomainError>,
        C: Fn(CrashPoint) -> bool,
    {
        let total_started = Instant::now();
        let lock_started = Instant::now();
        let mut current = lease.snapshot.lock().map_err(|_| state_lock_error())?;
        let state_lock = FileLock::acquire(&self.base.join("runtime-state.lock"))?;
        let lock_wait_ns = lock_started.elapsed().as_nanos();
        self.validate_lease(lease)?;

        let parse_ns = if current.is_none() {
            let parse_started = Instant::now();
            *current = Some(Arc::new(self.read_snapshot()?));
            parse_started.elapsed().as_nanos()
        } else {
            0
        };
        let snapshot = current.as_ref().expect("canonical snapshot is loaded");
        if snapshot.state.store_revision != expected_revision {
            return Err(DomainError::new(
                ErrorCode::RevisionConflict,
                "store revision does not match",
            ));
        }

        let mutation_started = Instant::now();
        let mut state = snapshot.state.clone();
        mutate(&mut state)?;
        if state.store_revision != expected_revision {
            return Err(DomainError::new(
                ErrorCode::RevisionConflict,
                "domain mutation changed the store revision",
            ));
        }
        state.store_revision = expected_revision.checked_add(1).ok_or_else(|| {
            DomainError::new(ErrorCode::ResourceLimit, "store revision exhausted")
        })?;
        let domain_mutation_ns = mutation_started.elapsed().as_nanos();

        let serialize_started = Instant::now();
        let bytes = serde_json::to_vec(&state).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "store serialization failed")
        })?;
        validate_state(&state, bytes.len())?;
        let unused_reservations = state.reservations.iter().try_fold(0_usize, |sum, item| {
            usize::try_from(item.reserved_bytes)
                .ok()
                .and_then(|value| sum.checked_add(value))
        });
        if bytes.len() > STORE_LIMIT_BYTES
            || unused_reservations
                .and_then(|reserved| bytes.len().checked_add(reserved))
                .is_none_or(|total| total > STORE_LIMIT_BYTES)
        {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "store plus reservations exceeds hard limit",
            ));
        }
        let serialize_ns = serialize_started.elapsed().as_nanos();
        if crash(CrashPoint::BeforeTempCreate) {
            return Err(injected_crash());
        }

        let write_started = Instant::now();
        // The name depends only on the revision this commit produces, and a commit that did not
        // land leaves the revision where it was, so the next attempt reuses the name. A file left
        // there by a writer that died mid-commit is removed under the state lock; one this commit
        // cannot finish is removed here.
        let temporary = self
            .base
            .join(format!(".runtime-state.{}.tmp", state.store_revision));
        match fs::remove_file(&temporary) {
            Ok(()) => sync_directory(&self.base)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("remove temp state", &temporary, error)),
        }
        let mut file = open_new_private(&temporary)?;
        let written = file
            .write_all(&bytes)
            .map_err(|error| io_error("write temp state", &temporary, error))
            .and_then(|()| {
                file.sync_all()
                    .map_err(|error| io_error("sync temp state", &temporary, error))
            });
        drop(file);
        if let Err(error) = written {
            discard_temporary(&self.base, &temporary);
            return Err(error);
        }
        let temp_write_fsync_ns = write_started.elapsed().as_nanos();
        if crash(CrashPoint::AfterTempFsync) {
            return Err(injected_crash());
        }

        let rename_started = Instant::now();
        if let Err(error) = replace_file(&temporary, &self.base.join("runtime-state.json")) {
            discard_temporary(&self.base, &temporary);
            return Err(error);
        }
        if crash(CrashPoint::AfterRename) {
            return Err(injected_crash());
        }
        sync_directory(&self.base)?;
        state_lock.sync()?;
        let rename_directory_fsync_ns = rename_started.elapsed().as_nanos();
        *current = Some(Arc::new(StateSnapshot {
            state,
            bytes: bytes.len() as u64,
        }));
        Ok(CommitInstrumentation {
            lock_wait_ns,
            parse_ns,
            domain_mutation_ns,
            serialize_ns,
            temp_write_fsync_ns,
            rename_directory_fsync_ns,
            total_ns: total_started.elapsed().as_nanos(),
        })
    }

    pub fn cleanup_task_temporary(
        &self,
        lease: &LifetimeLease,
        task_id: &contract::TaskId,
        recovery: &crate::GuardRecovery,
    ) -> Result<bool, DomainError> {
        self.validate_lease(lease)?;
        if !matches!(recovery, crate::GuardRecovery::Clean { .. }) {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "Task temporary data requires clean guard proof",
            ));
        }
        let temporary = self.base.join("tmp").join(task_id.as_str());
        match fs::remove_dir_all(&temporary) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io_error("remove task temp", &temporary, error)),
        }
        sync_directory(&self.base.join("tmp"))?;
        Ok(true)
    }

    pub fn validate_lease(&self, lease: &LifetimeLease) -> Result<(), DomainError> {
        if lease.base != self.base {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "lifetime lease belongs to another store",
            ));
        }
        let owner: RuntimeOwner = read_json(&self.base.join("runtime-owner.json"))?;
        let live: RuntimeLive = read_json(&self.base.join("runtime-live.json"))?;
        let fence = WriterFence {
            runtime_epoch: lease.live.runtime_epoch.clone(),
            host: lease.live.host,
            host_generation: lease.live.host_generation,
            runtime_instance_id: lease.live.runtime_instance_id.clone(),
        };
        if live != lease.live || !fence.matches(&owner, &live) {
            return Err(DomainError::new(
                ErrorCode::StaleAuthority,
                "lifetime lease is stale",
            ));
        }
        Ok(())
    }
}

fn state_lock_error() -> DomainError {
    DomainError::new(ErrorCode::InternalError, "canonical snapshot lock failed")
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, DomainError> {
    let bytes = fs::read(path).map_err(|error| io_error("read json", path, error))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "canonical JSON is corrupt"))
}

pub fn read_optional_json<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, DomainError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("read json", path, error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "canonical JSON is corrupt"))
}

pub fn decode_canonical_state(bytes: &[u8]) -> Result<CanonicalState, DomainError> {
    if bytes.len() > STORE_LIMIT_BYTES {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "store is too large",
        ));
    }
    if let Ok(state) = serde_json::from_slice::<CanonicalState>(bytes) {
        validate_state(&state, bytes.len())?;
        return Ok(state);
    }
    let mut value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "canonical JSON is corrupt"))?;
    if value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
    {
        return Err(DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "unsupported store schema",
        ));
    }
    let pre_r1 = migrate_pre_r1_canonical_value(&mut value);
    if !migrate_pre_r4_results(&mut value) && !pre_r1 {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "canonical JSON is corrupt",
        ));
    }
    let state: CanonicalState = serde_json::from_value(value)
        .map_err(|_| DomainError::new(ErrorCode::IoError, "canonical JSON is corrupt"))?;
    validate_state(&state, bytes.len())?;
    Ok(state)
}

// Preserve terminal metadata while the retired artifact records expire in the old store.
fn migrate_pre_r4_results(root: &mut serde_json::Value) -> bool {
    let mut changed = false;
    if let Some(tasks) = root
        .get_mut("tasks")
        .and_then(serde_json::Value::as_array_mut)
    {
        for task in tasks {
            let fields: &[&str] = match task.get("tool").and_then(serde_json::Value::as_str) {
                Some("command") => &["stdout_ref", "stderr_ref"],
                Some("network") => &["capture_ref"],
                _ => &[],
            };
            if let Some(result) = task
                .get_mut("result")
                .and_then(serde_json::Value::as_object_mut)
            {
                for field in fields {
                    changed |= result.remove(*field).is_some();
                }
            }
        }
    }
    if let Some(requests) = root
        .get_mut("request_records")
        .and_then(serde_json::Value::as_array_mut)
    {
        for request in requests {
            let Some(payload) = request.pointer_mut("/synchronous_execution/payload") else {
                continue;
            };
            if payload.get("type").and_then(serde_json::Value::as_str) == Some("NetworkCall")
                && payload.pointer("/value/input").is_some_and(|input| {
                    input.get("capture_ref").is_some()
                        || input.get("packet_ref").is_some()
                        || input.pointer("/packet/packet_ref").is_some()
                })
            {
                // Preserve the request ID and recorded settlement for deduplication. A
                // native executor cannot start an obsolete packet or capture instruction.
                *payload = serde_json::json!({
                    "type": "OpaqueOperation",
                    "value": "retired network artifact input"
                });
                changed = true;
            }
        }
    }
    changed
}

const REMOVED_PROVIDERS: [&str; 6] = [
    "app_native",
    "app_framework",
    "shizuku",
    "accessibility",
    "media_projection",
    "notification_listener",
];

fn migrate_pre_r1_canonical_value(root: &mut serde_json::Value) -> bool {
    let Some(obj) = root.as_object_mut() else {
        return false;
    };
    let mut migrated = false;
    migrate_pre_r1_automations(obj, &mut migrated);
    let (dropped_tasks, mut dropped_execs, dropped_reqs) =
        migrate_pre_r1_tasks(obj, &mut migrated);
    migrate_pre_r1_requests(
        obj,
        &dropped_tasks,
        &dropped_reqs,
        &mut dropped_execs,
        &mut migrated,
    );
    if (!dropped_execs.is_empty() || !dropped_tasks.is_empty())
        && let Some(reservations) = obj
            .get_mut("reservations")
            .and_then(serde_json::Value::as_array_mut)
    {
        reservations.retain(|entry| {
            let exec_dropped = entry
                .get("execution_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| dropped_execs.contains(id));
            let task_dropped = entry
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| dropped_tasks.contains(id));
            !exec_dropped && !task_dropped
        });
    }
    migrated
}

fn migrate_pre_r1_automations(
    root: &mut serde_json::Map<String, serde_json::Value>,
    migrated: &mut bool,
) {
    let Some(automations) = root
        .get_mut("automations")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for entry in automations {
        let Some(record) = entry.as_object_mut() else {
            continue;
        };
        let Some(automation) = record
            .get_mut("automation")
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        let Some(action) = automation.get_mut("action") else {
            continue;
        };
        if uses_pre_r1_node_target(action) {
            *action = serde_json::json!({
                "type": "legacy_visual",
                "original_action": action.take(),
            });
            automation.insert("enabled".to_owned(), false.into());
            record.remove("next_due_at");
            record.remove("run_requested_at");
            *migrated = true;
        } else {
            strip_coordinate_target_from_step(action, migrated);
        }
    }
}

fn uses_pre_r1_node_target(step: &serde_json::Value) -> bool {
    match step.get("type").and_then(serde_json::Value::as_str) {
        Some("call") => {
            step.get("tool").and_then(serde_json::Value::as_str) == Some("visual")
                && step.get("action").and_then(serde_json::Value::as_str) == Some("interact")
                && step.get("args").is_some_and(is_pre_r1_node_target)
        }
        Some("sequence") => step
            .get("children")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|children| children.iter().any(uses_pre_r1_node_target)),
        Some("conditional") => {
            step.get("then").is_some_and(uses_pre_r1_node_target)
                || step.get("else").is_some_and(uses_pre_r1_node_target)
        }
        Some("repeat") => step.get("action").is_some_and(uses_pre_r1_node_target),
        _ => false,
    }
}

fn is_pre_r1_node_target(args: &serde_json::Value) -> bool {
    args.get("target").and_then(serde_json::Value::as_str) == Some("node")
        || args.get("node_ref").is_some()
}

fn strip_coordinate_target(args: &mut serde_json::Value, migrated: &mut bool) {
    if let Some(obj) = args.as_object_mut()
        && matches!(
            obj.get("operation").and_then(serde_json::Value::as_str),
            Some("tap" | "long_press")
        )
        && obj.get("target").and_then(serde_json::Value::as_str) == Some("coordinate")
    {
        obj.remove("target");
        *migrated = true;
    }
}

fn strip_coordinate_target_from_step(step: &mut serde_json::Value, migrated: &mut bool) {
    match step.get("type").and_then(serde_json::Value::as_str) {
        Some("call") => {
            if step.get("tool").and_then(serde_json::Value::as_str) == Some("visual")
                && step.get("action").and_then(serde_json::Value::as_str) == Some("interact")
                && let Some(args) = step.get_mut("args")
            {
                strip_coordinate_target(args, migrated);
            }
        }
        Some("sequence") => {
            if let Some(children) = step
                .get_mut("children")
                .and_then(serde_json::Value::as_array_mut)
            {
                for child in children {
                    strip_coordinate_target_from_step(child, migrated);
                }
            }
        }
        Some("conditional") => {
            if let Some(branch) = step.get_mut("then") {
                strip_coordinate_target_from_step(branch, migrated);
            }
            if let Some(branch) = step.get_mut("else") {
                strip_coordinate_target_from_step(branch, migrated);
            }
        }
        Some("repeat") => {
            if let Some(action) = step.get_mut("action") {
                strip_coordinate_target_from_step(action, migrated);
            }
        }
        _ => {}
    }
}

fn migrate_pre_r1_tasks(
    root: &mut serde_json::Map<String, serde_json::Value>,
    migrated: &mut bool,
) -> (HashSet<String>, HashSet<String>, HashSet<String>) {
    let mut dropped_tasks = HashSet::new();
    let mut dropped_execs = HashSet::new();
    let mut dropped_reqs = HashSet::new();
    let Some(tasks) = root
        .get_mut("tasks")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return (dropped_tasks, dropped_execs, dropped_reqs);
    };
    tasks.retain_mut(|task| {
        let Some(obj) = task.as_object_mut() else {
            return true;
        };
        if clean_or_drop_execution_fields(obj, false, migrated) {
            *migrated = true;
            if let Some(id) = obj.get("task_id").and_then(serde_json::Value::as_str) {
                dropped_tasks.insert(id.to_owned());
            }
            if let Some(id) = obj.get("execution_id").and_then(serde_json::Value::as_str) {
                dropped_execs.insert(id.to_owned());
            }
            if let Some(id) = obj.get("request_id").and_then(serde_json::Value::as_str) {
                dropped_reqs.insert(id.to_owned());
            }
            return false;
        }
        true
    });
    (dropped_tasks, dropped_execs, dropped_reqs)
}

fn migrate_pre_r1_requests(
    root: &mut serde_json::Map<String, serde_json::Value>,
    dropped_tasks: &HashSet<String>,
    dropped_reqs: &HashSet<String>,
    dropped_execs: &mut HashSet<String>,
    migrated: &mut bool,
) {
    let Some(records) = root
        .get_mut("request_records")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    records.retain_mut(|record| {
        let Some(obj) = record.as_object_mut() else {
            return true;
        };
        let req_dropped = obj
            .get("request_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| dropped_reqs.contains(id));
        let task_dropped = obj
            .get("task_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| dropped_tasks.contains(id));
        if req_dropped || task_dropped {
            *migrated = true;
            return false;
        }
        if let Some(sync_exec) = obj
            .get_mut("synchronous_execution")
            .and_then(serde_json::Value::as_object_mut)
            && clean_or_drop_execution_fields(sync_exec, true, migrated)
        {
            if let Some(id) = sync_exec.get("execution_id").and_then(serde_json::Value::as_str) {
                dropped_execs.insert(id.to_owned());
            }
            *migrated = true;
            return false;
        }
        true
    });
}

fn clean_or_drop_execution_fields(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    is_sync: bool,
    migrated: &mut bool,
) -> bool {
    if obj.get("executor").is_some_and(is_removed_executor) {
        *migrated = true;
        return true;
    }
    if let Some(route) = obj
        .get_mut("route")
        .and_then(serde_json::Value::as_object_mut)
    {
        match route.get("kind").and_then(serde_json::Value::as_str) {
            Some("filesystem") => {
                if route.remove("app_preflight").is_some() {
                    *migrated = true;
                }
                if route.remove("shizuku_preflight").is_some() {
                    *migrated = true;
                }
            }
            Some("android")
                if route.get("action").and_then(serde_json::Value::as_str)
                    == Some("package_inspect") =>
            {
                if route.remove("fact").is_some() {
                    *migrated = true;
                }
            }
            Some("network")
                if route.get("route").and_then(serde_json::Value::as_str)
                    == Some("read_only_route_supplement") =>
            {
                *migrated = true;
                return true;
            }
            Some("visual")
                if route.get("route").and_then(serde_json::Value::as_str)
                    == Some("accessibility_node") =>
            {
                *migrated = true;
                return true;
            }
            _ => {}
        }
    }
    if let Some(payload) = obj
        .get_mut("payload")
        .and_then(serde_json::Value::as_object_mut)
    {
        match payload.get("type").and_then(serde_json::Value::as_str) {
            Some("VisualCall") => {
                if let Some(env) = payload
                    .get_mut("value")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    if env
                        .get("image_source")
                        .and_then(|s| s.get("executor"))
                        .is_some_and(is_removed_executor)
                        || env
                            .get("hierarchy_source")
                            .and_then(|s| s.get("executor"))
                            .is_some_and(is_removed_executor)
                        || env
                            .get("path_source_executor")
                            .is_some_and(is_removed_executor)
                    {
                        *migrated = true;
                        return true;
                    }
                    if let Some(call) = env
                        .get_mut("call")
                        .and_then(serde_json::Value::as_object_mut)
                        && call.get("action").and_then(serde_json::Value::as_str) == Some("interact")
                    {
                        if call.get("input").is_some_and(is_pre_r1_node_target) {
                            return true;
                        }
                        if let Some(input) = call.get_mut("input") {
                            strip_coordinate_target(input, migrated);
                        }
                    }
                }
            }
            Some("AutomationCall") => {
                if let Some(call) = payload
                    .get_mut("value")
                    .and_then(serde_json::Value::as_object_mut)
                    && call.get("tool").and_then(serde_json::Value::as_str) == Some("visual")
                    && call.get("action").and_then(serde_json::Value::as_str) == Some("interact")
                {
                    if call.get("args").is_some_and(is_pre_r1_node_target) {
                        return true;
                    }
                    if let Some(args) = call.get_mut("args") {
                        strip_coordinate_target(args, migrated);
                    }
                }
            }
            _ => {}
        }
    }
    if is_sync
        && let Some(result) = obj
            .get_mut("result")
            .and_then(serde_json::Value::as_object_mut)
    {
        if result.get("target").and_then(serde_json::Value::as_str) == Some("node") {
            *migrated = true;
            return true;
        }
        if let Some(interact) = result
            .get_mut("interact")
            .and_then(serde_json::Value::as_object_mut)
            && interact.remove("node_unavailable_reason").is_some()
        {
            *migrated = true;
        }
        if let Some(nodes) = result
            .get_mut("nodes")
            .and_then(serde_json::Value::as_array_mut)
        {
            for node in nodes.iter_mut() {
                if let Some(node_obj) = node.as_object_mut()
                    && node_obj.remove("node_ref").is_some()
                {
                    *migrated = true;
                }
            }
        }
    }
    false
}

fn is_removed_executor(executor: &serde_json::Value) -> bool {
    let Some(obj) = executor.as_object() else {
        return false;
    };
    obj.get("host").and_then(serde_json::Value::as_str) == Some("apk_runtime")
        || matches!(
            obj.get("execution_class").and_then(serde_json::Value::as_str),
            Some("app" | "shizuku")
        )
        || obj
            .get("provider")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|p| REMOVED_PROVIDERS.contains(&p))
}

pub fn atomic_replace_json<T: Serialize>(
    base: &Path,
    name: &str,
    value: &T,
) -> Result<(), DomainError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "JSON serialization failed"))?;
    atomic_replace_bytes(base, name, &bytes)
}

pub fn atomic_replace_bytes(base: &Path, name: &str, bytes: &[u8]) -> Result<(), DomainError> {
    let temporary = base.join(format!(".{name}.tmp"));
    match fs::remove_file(&temporary) {
        Ok(()) => sync_directory(base)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error("remove temp file", &temporary, error)),
    }
    let mut file = open_new_private(&temporary)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        discard_temporary(base, &temporary);
        return Err(io_error("write temp file", &temporary, error));
    }
    replace_file(&temporary, &base.join(name))?;
    sync_directory(base)
}

fn write_new_json<T: Serialize>(path: &Path, value: &T) -> Result<(), DomainError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "JSON serialization failed"))?;
    let mut file = open_new_private(path)?;
    file.write_all(&bytes)
        .map_err(|error| io_error("write json", path, error))?;
    file.sync_all()
        .map_err(|error| io_error("sync json", path, error))
}

/// Removes the temporary file of a commit that failed. The commit's own error is what the caller
/// reports; a temporary that cannot be removed now is removed by the next commit of that revision.
fn discard_temporary(base: &Path, temporary: &Path) {
    if fs::remove_file(temporary).is_ok() {
        let _ = sync_directory(base);
    }
}

fn open_new_private(path: &Path) -> Result<fs::File, DomainError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| io_error("create private file", path, error))
}

fn open_lock_file(path: &Path) -> Result<(), DomainError> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| io_error("open lock file", path, error))
}

/// Creates each missing directory from the canonical `base` down to `directory`, each one
/// readable by its writer alone.
pub fn create_canonical_directory(base: &Path, directory: &Path) -> Result<(), DomainError> {
    let relative = directory.strip_prefix(base).map_err(|_| {
        DomainError::new(
            ErrorCode::InternalError,
            "store directory is outside the canonical base",
        )
    })?;
    let mut current = base.to_path_buf();
    for component in relative.components() {
        current.push(component);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&current) {
            Ok(()) => sync_directory(current.parent().expect("created directory has a parent"))?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("create directory", &current, error)),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file(source: &Path, target: &Path) -> Result<(), DomainError> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let source_w = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let target_w = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        MoveFileExW(
            source_w.as_ptr(),
            target_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        return Err(io_error(
            "replace file",
            target,
            std::io::Error::last_os_error(),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(source: &Path, target: &Path) -> Result<(), DomainError> {
    fs::rename(source, target).map_err(|error| io_error("rename file", target, error))
}

fn exclusive_error(path: &Path, error: std::io::Error) -> DomainError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        DomainError::new(
            ErrorCode::AlreadyExists,
            "exclusive commit destination already exists",
        )
    } else {
        io_error("exclusive link", path, error)
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
pub(crate) fn replace_file_exclusive(source: &Path, target: &Path) -> Result<(), DomainError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let invalid = || DomainError::new(ErrorCode::IoError, "commit path is invalid");
    let source = CString::new(source.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let target_c = CString::new(target.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target_c.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_uint,
        )
    };
    if result != 0 {
        return Err(exclusive_error(target, std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
pub(crate) fn replace_file_exclusive(source: &Path, target: &Path) -> Result<(), DomainError> {
    fs::hard_link(source, target).map_err(|error| exclusive_error(target, error))?;
    fs::remove_file(source).map_err(|error| io_error("remove exclusive temp", source, error))
}

fn validate_state(state: &CanonicalState, encoded_bytes: usize) -> Result<(), DomainError> {
    if state.schema_version != 1 {
        return Err(DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "unsupported store schema",
        ));
    }
    if state.request_records.len() > 4096
        || state.automations.len() > 256
        || state.artifact_manifest.len() > crate::MAX_ARTIFACT_RECORDS
    {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "store collection exceeds its record limit",
        ));
    }
    let mut identities = HashSet::new();
    if state
        .request_records
        .iter()
        .any(|record| !identities.insert(record.request_id.as_str().to_owned()))
    {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "duplicate request identity",
        ));
    }
    identities.clear();
    for record in &state.automations {
        domain::validate_automation(&record.automation)
            .map_err(|_| DomainError::new(ErrorCode::IoError, "canonical Automation is invalid"))?;
    }
    if state
        .tasks
        .iter()
        .any(|task| !identities.insert(task.task_id.as_str().to_owned()))
    {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "duplicate Task identity",
        ));
    }
    identities.clear();
    if state
        .tasks
        .iter()
        .any(|task| !identities.insert(task.execution_id.as_str().to_owned()))
    {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "duplicate Task execution identity",
        ));
    }
    let running = state
        .tasks
        .iter()
        .filter(|task| task.state == contract::TaskState::Running)
        .count();
    let queued = state
        .tasks
        .iter()
        .filter(|task| {
            matches!(
                task.state,
                contract::TaskState::Created | contract::TaskState::Queued
            )
        })
        .count();
    let terminal = state.tasks.len().saturating_sub(running + queued);
    if running > 64 || queued > 256 || terminal > 500 {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "Task registry exceeds its retention limit",
        ));
    }
    identities.clear();
    if state
        .automations
        .iter()
        .any(|record| !identities.insert(record.automation.automation_id.as_str().to_owned()))
    {
        return Err(DomainError::new(
            ErrorCode::IoError,
            "duplicate Automation identity",
        ));
    }
    identities.clear();
    let mut per_automation = HashMap::<String, usize>::new();
    let mut terminal_automation_executions = 0_usize;
    let mut non_terminal_automation_executions = 0_usize;
    for execution in &state.automation_executions {
        if !identities.insert(execution.summary.execution_id.as_str().to_owned()) {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "duplicate AutomationExecution identity",
            ));
        }
        if matches!(
            execution.summary.state,
            contract::AutomationExecutionState::Queued
                | contract::AutomationExecutionState::Running
        ) {
            non_terminal_automation_executions += 1;
        } else {
            terminal_automation_executions += 1;
            *per_automation
                .entry(execution.automation_id.as_str().to_owned())
                .or_default() += 1;
        }
    }
    if terminal_automation_executions > 2000
        || non_terminal_automation_executions > 320
        || per_automation.values().any(|count| *count > 100)
    {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "AutomationExecution history exceeds its retention limit",
        ));
    }
    identities.clear();
    let mut artifact_bytes = 0_u64;
    for artifact in &state.artifact_manifest {
        validate_artifact_record(artifact)?;
        if !identities.insert(artifact.artifact_ref.clone()) {
            return Err(DomainError::new(
                ErrorCode::IoError,
                "duplicate artifact reference",
            ));
        }
        artifact_bytes = artifact_bytes.checked_add(artifact.size).ok_or_else(|| {
            DomainError::new(
                ErrorCode::ResourceLimit,
                "artifact byte accounting overflow",
            )
        })?;
    }
    if artifact_bytes > crate::MAX_ARTIFACT_TOTAL_BYTES {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "artifact manifest exceeds its byte limit",
        ));
    }
    identities.clear();
    let reserved_bytes = state
        .reservations
        .iter()
        .try_fold(0_usize, |sum, reservation| {
            if reservation.reserved_bytes < runtime::RESERVE_FLOOR_BYTES
                || !identities.insert(reservation.execution_id.as_str().to_owned())
            {
                return None;
            }
            usize::try_from(reservation.reserved_bytes)
                .ok()
                .and_then(|value| sum.checked_add(value))
        });
    if reserved_bytes
        .and_then(|reserved| encoded_bytes.checked_add(reserved))
        .is_none_or(|total| total > STORE_LIMIT_BYTES)
    {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "store plus reservations exceeds hard limit",
        ));
    }
    runtime::RuntimeState::try_from(state.clone()).map_err(|_| {
        DomainError::new(
            ErrorCode::IoError,
            "canonical Task or request state is invalid",
        )
    })?;
    Ok(())
}

fn injected_crash() -> DomainError {
    DomainError::new(ErrorCode::IoError, "injected commit crash")
}

/// Executions left `running` by a Runtime instance that is gone: a synchronous execution still
/// running, or a Task that is neither terminal nor an AutomationExecution container. A daemon that
/// finds one without a guard proof refuses to recover ("prior execution cleanup is unverified")
/// and exits, which no reboot changes; clearing them is the user's recovery until the settlement
/// path stops leaving them behind.
fn stranded(state: &CanonicalState) -> (Vec<usize>, Vec<usize>) {
    let requests = state
        .request_records
        .iter()
        .enumerate()
        .filter(|(_, request)| {
            request
                .synchronous_execution
                .as_ref()
                .is_some_and(|execution| !execution.state.is_terminal())
        })
        .map(|(index, _)| index)
        .collect();
    let tasks = state
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| {
            task.automation_owner.is_none()
                && matches!(
                    task.state,
                    contract::TaskState::Created
                        | contract::TaskState::Queued
                        | contract::TaskState::Running
                )
        })
        .map(|(index, _)| index)
        .collect();
    (requests, tasks)
}

/// How many stranded executions the store holds. While no Runtime holds the live lock every
/// unsettled execution is stranded; while one does (a daemon that keeps restarting and refusing to
/// recover holds it for most of each attempt), only those of an instance other than the live one.
pub fn stranded_execution_count(base: &Path) -> Result<usize, DomainError> {
    let path = base.join("runtime-state.json");
    if !path.exists() {
        return Ok(0);
    }
    let live_instance = match FileLock::try_acquire(&base.join("runtime-live.lock"))? {
        Some(_free) => None,
        None => {
            Some(read_json::<RuntimeLive>(&base.join("runtime-live.json"))?.runtime_instance_id)
        }
    };
    let _state_lock = FileLock::acquire(&base.join("runtime-state.lock"))?;
    let state = decode_canonical_state(
        &fs::read(&path).map_err(|error| io_error("read state", &path, error))?,
    )?;
    let (requests, tasks) = stranded(&state);
    let foreign = |instance: Option<&contract::UuidV4>| match (&live_instance, instance) {
        (None, _) => true,
        (Some(live), Some(instance)) => live != instance,
        (Some(_), None) => false,
    };
    let requests = requests
        .into_iter()
        .filter(|index| {
            foreign(
                state.request_records[*index]
                    .synchronous_execution
                    .as_ref()
                    .map(|execution| &execution.executor.fence.runtime_instance_id),
            )
        })
        .count();
    let tasks = tasks
        .into_iter()
        .filter(|index| {
            foreign(
                state.tasks[*index]
                    .executor
                    .as_ref()
                    .map(|executor| &executor.fence.runtime_instance_id),
            )
        })
        .count();
    Ok(requests + tasks)
}

/// Marks every stranded execution interrupted the way `recover_old_instance` settles a lost
/// instance, and releases its reservation. Refused while a live Runtime owns the store; the live
/// lock is held for the whole rewrite so no host starts on the half-written state.
/// A daemon that keeps restarting holds the live lock for most of each attempt, so the lock is
/// retried until `wait` has passed before the clear is refused.
pub fn clear_stranded_executions(
    base: &Path,
    ended_at: &str,
    now_ms: u64,
    wait: std::time::Duration,
) -> Result<usize, DomainError> {
    let deadline = Instant::now() + wait;
    let _live = loop {
        if let Some(lock) = FileLock::try_acquire(&base.join("runtime-live.lock"))? {
            break lock;
        }
        if Instant::now() >= deadline {
            return Err(DomainError::new(
                ErrorCode::HostTransitionPending,
                "a live Runtime owns the store",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let _state_lock = FileLock::acquire(&base.join("runtime-state.lock"))?;
    let path = base.join("runtime-state.json");
    let mut state = decode_canonical_state(
        &fs::read(&path).map_err(|error| io_error("read state", &path, error))?,
    )?;
    let (requests, tasks) = stranded(&state);
    if requests.is_empty() && tasks.is_empty() {
        return Ok(0);
    }
    let expires_at_ms = now_ms.saturating_add(86_400_000);
    let mut released = HashSet::new();
    let interrupted_error = |operation: String| contract::PublicError {
        code: ErrorCode::IoError,
        operation,
        retryable: false,
        message: None,
        capability: None,
        details: None,
    };
    for index in &requests {
        let request = &mut state.request_records[*index];
        if let Some(execution) = request.synchronous_execution.as_mut() {
            execution.state = runtime::SynchronousExecutionState::Interrupted;
            execution.ended_at = Some(ended_at.to_owned());
            execution.error = Some(interrupted_error(execution.operation.clone()));
            execution.terminal_bytes = runtime::RESERVE_FLOOR_BYTES.min(execution.reserved_bytes);
            released.insert(execution.execution_id.as_str().to_owned());
        }
        request.expires_at_ms = Some(expires_at_ms);
    }
    for index in &tasks {
        let task = &mut state.tasks[*index];
        let tool = serde_json::to_value(task.tool)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        task.state = contract::TaskState::Interrupted;
        task.ended_at = Some(ended_at.to_owned());
        task.error = Some(interrupted_error(format!("{tool}.{}", task.action)));
        released.insert(task.execution_id.as_str().to_owned());
        let request_id = task.request_id.clone();
        if let Some(request_id) = request_id
            && let Some(request) = state
                .request_records
                .iter_mut()
                .find(|request| request.request_id == request_id)
        {
            request.expires_at_ms = Some(expires_at_ms);
        }
    }
    state
        .reservations
        .retain(|reservation| !released.contains(reservation.execution_id.as_str()));
    state.store_revision = state
        .store_revision
        .checked_add(1)
        .ok_or_else(|| DomainError::new(ErrorCode::ResourceLimit, "store revision exhausted"))?;
    // The rewritten state must still be a state the Runtime accepts.
    let encoded = serde_json::to_vec(&state)
        .map_err(|_| DomainError::new(ErrorCode::InternalError, "JSON serialization failed"))?;
    decode_canonical_state(&encoded)?;
    atomic_replace_json(base, "runtime-state.json", &state)?;
    Ok(requests.len() + tasks.len())
}

/// Prepares the signing-key directory belonging to the installed module.
pub fn create_apk_signing_directory(module_id: &str) -> Result<PathBuf, DomainError> {
    let identity = domain::ModuleIdentity::for_module_id(module_id)
        .ok_or_else(|| DomainError::invalid("the signing module is unknown"))?;
    let base = identity.state_base();
    let keys = base.join("keys");
    create_canonical_directory(&base, &keys)?;
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b3_missing_optional_json_is_none_and_io_error_reports_operation_and_path() {
        let missing = std::env::temp_dir().join(format!(
            "harnessgeek-b3-missing-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&missing);
        assert_eq!(read_optional_json::<serde_json::Value>(&missing).unwrap(), None);
        let error = read_json::<serde_json::Value>(&missing).unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.reason, "read json");
        assert_eq!(
            error.peer_reason.as_deref(),
            Some(missing.to_string_lossy().as_ref())
        );
    }
}
