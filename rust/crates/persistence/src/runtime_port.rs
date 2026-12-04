use crate::{CanonicalState, LifetimeLease, StateStore, atomic::StateSnapshot};
use contract::ErrorCode;
use domain::DomainError;
use runtime::{PersistencePort, RuntimeState};
use std::sync::{Arc, Mutex};

/// How many artifact publications a single Runtime commit rebases across before it reports the
/// conflict; each rebase needs another publication to land inside one commit.
const REBASE_ATTEMPTS: usize = 8;

#[derive(Clone)]
pub struct JsonPersistencePort {
    store: Arc<StateStore>,
    lease: Arc<LifetimeLease>,
    /// The last snapshot issued to the Runtime, used to rebase across artifact-only commits.
    loaded: Arc<Mutex<Option<Arc<StateSnapshot>>>>,
}

impl JsonPersistencePort {
    pub fn new(store: Arc<StateStore>, lease: Arc<LifetimeLease>) -> Self {
        Self {
            store,
            lease,
            loaded: Arc::new(Mutex::new(None)),
        }
    }
}

fn runtime_unchanged(previous: &CanonicalState, current: &CanonicalState) -> bool {
    previous.schema_version == current.schema_version
        && previous.request_records == current.request_records
        && previous.tasks == current.tasks
        && previous.automations == current.automations
        && previous.automation_executions == current.automation_executions
        && previous.last_default_network == current.last_default_network
        && previous.reservations == current.reservations
}

impl PersistencePort for JsonPersistencePort {
    fn load(&self) -> Result<RuntimeState, DomainError> {
        let snapshot = self.store.load_snapshot(&self.lease)?;
        let mut state = RuntimeState::try_from(snapshot.state.clone())?;
        state.used_bytes = snapshot.bytes;
        *self
            .loaded
            .lock()
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "store view lock failed"))? =
            Some(snapshot);
        Ok(state)
    }

    fn compare_and_commit(
        &self,
        expected_revision: u64,
        candidate: RuntimeState,
    ) -> Result<(), DomainError> {
        if candidate.revision
            != expected_revision.checked_add(1).ok_or_else(|| {
                DomainError::new(ErrorCode::ResourceLimit, "store revision exhausted")
            })?
        {
            return Err(DomainError::new(
                ErrorCode::RevisionConflict,
                "candidate revision is not the next revision",
            ));
        }
        let replacement = CanonicalState::try_from(&candidate)?;
        // The artifact store publishes and evicts under its own lock, so a capture that settles
        // while this commit is prepared advances the revision without touching anything this
        // commit owns. The commit rebases across such publications; any other change is a conflict.
        let loaded = self
            .loaded
            .lock()
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "store view lock failed"))?
            .clone()
            .filter(|snapshot| snapshot.state.store_revision == expected_revision);
        let mut revision = expected_revision;
        for _ in 0..REBASE_ATTEMPTS {
            let mut attempt = replacement.clone();
            attempt.store_revision = revision;
            let rebased = revision != expected_revision;
            let view = loaded.clone();
            let committed = self
                .store
                .compare_and_commit(&self.lease, revision, move |state| {
                    if rebased
                        && !view
                            .as_ref()
                            .is_some_and(|old| runtime_unchanged(&old.state, state))
                    {
                        return Err(DomainError::new(
                            ErrorCode::RevisionConflict,
                            "the Runtime-owned state changed since it was loaded",
                        ));
                    }
                    attempt.artifact_manifest = state.artifact_manifest.clone();
                    *state = attempt;
                    Ok(())
                });
            match committed {
                Ok(_) => return Ok(()),
                Err(error) if error.code == ErrorCode::RevisionConflict && loaded.is_some() => {
                    let current = self.store.load_snapshot(&self.lease)?;
                    if current.state.store_revision == revision
                        || !loaded
                            .as_ref()
                            .is_some_and(|old| runtime_unchanged(&old.state, &current.state))
                    {
                        return Err(error);
                    }
                    revision = current.state.store_revision;
                }
                Err(error) => return Err(error),
            }
        }
        Err(DomainError::new(
            ErrorCode::RevisionConflict,
            "artifact publications kept advancing the store revision",
        ))
    }
}
