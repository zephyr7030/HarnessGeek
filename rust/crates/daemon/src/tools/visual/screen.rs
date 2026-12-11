use crate::id::UuidV4;
use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[derive(Default)]
pub(crate) struct ScreenQueue {
    queue: Arc<AsyncMutex<()>>,
    lease: Mutex<Weak<ScreenPermit>>,
}

/// The screen held by an agent turn or an automation run until this is dropped: meanwhile only
/// interactions that carry its id are admitted.
pub(crate) struct ScreenPermit {
    id: UuidV4,
    _guard: OwnedMutexGuard<()>,
}

impl ScreenPermit {
    pub(crate) fn id(&self) -> &UuidV4 {
        &self.id
    }
}

pub(crate) enum AdmittedInput {
    Direct { _guard: OwnedMutexGuard<()> },
    Leased { _permit: Arc<ScreenPermit> },
}

impl ScreenQueue {
    pub(crate) async fn hold(&self) -> Result<Arc<ScreenPermit>, ToolError> {
        let guard = Arc::clone(&self.queue).lock_owned().await;
        let id = UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "UUID generation failed"))?;
        let permit = Arc::new(ScreenPermit { id, _guard: guard });
        *self
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::downgrade(&permit);
        Ok(permit)
    }

    /// Holds the lock until the admitted input returns, even if its caller stops waiting.
    pub(crate) fn admit(&self, presented: Option<&UuidV4>) -> Result<AdmittedInput, ToolError> {
        let held = self
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade();
        let denied = || {
            ToolError::new(
                ErrorCode::PermissionDenied,
                "screen input is leased to another caller",
            )
        };
        match (held, presented) {
            (None, None) => Arc::clone(&self.queue)
                .try_lock_owned()
                .map(|guard| AdmittedInput::Direct { _guard: guard })
                .map_err(|_| denied()),
            (None, Some(_)) => Err(ToolError::new(
                ErrorCode::StaleReference,
                "visual lease expired or was not issued",
            )),
            (Some(held), Some(presented)) if held.id() == presented => {
                Ok(AdmittedInput::Leased { _permit: held })
            }
            (Some(_), _) => Err(denied()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Waker},
    };

    fn enqueue(waiter: Pin<&mut impl Future>) {
        assert!(
            waiter
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }

    #[tokio::test]
    async fn the_screen_goes_to_waiters_in_arrival_order() {
        let screen = ScreenQueue::default();
        let held = screen.hold().await.unwrap();
        let mut first = Box::pin(screen.hold());
        let mut second = Box::pin(screen.hold());
        enqueue(first.as_mut());
        enqueue(second.as_mut());
        drop(held);

        enqueue(second.as_mut());
        drop(first.await.unwrap());
        assert!(
            second
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
        );
    }

    #[tokio::test]
    async fn cancelling_a_queued_task_releases_its_place_in_line() {
        let screen = ScreenQueue::default();
        let held = screen.hold().await.unwrap();
        let mut cancelled = Box::pin(screen.hold());
        let mut successor = Box::pin(screen.hold());
        enqueue(cancelled.as_mut());
        enqueue(successor.as_mut());
        drop(cancelled);
        drop(held);

        assert!(
            successor
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
        );
    }

    #[tokio::test]
    async fn screen_input_rejects_a_released_lease() {
        let screen = ScreenQueue::default();
        let held = screen.hold().await.unwrap();
        let id = held.id().clone();
        assert_eq!(
            screen.admit(None).err().unwrap().code,
            ErrorCode::PermissionDenied
        );
        let input = screen.admit(Some(&id)).unwrap();
        drop(held);
        assert!(screen.admit(None).is_err());
        drop(input);
        assert_eq!(
            screen.admit(Some(&id)).err().unwrap().code,
            ErrorCode::StaleReference
        );
        assert!(screen.admit(None).is_ok());
    }
}
