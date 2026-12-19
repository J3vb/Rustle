//! An account form owns one attempt at a time. Cancelling wakes an outstanding browser
//! or server request and prevents its final storage write, even if both finish together.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::EngineError;

const PENDING: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

#[derive(Debug, Default)]
struct State {
    phase: AtomicU8,
    removal: bool,
    cancelled: tokio::sync::Notify,
}

#[derive(Clone, Debug, Default)]
pub struct SetupAttempt(Arc<State>);

impl PartialEq for SetupAttempt {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SetupAttempt {}

impl SetupAttempt {
    /// A confirmed removal runs to completion even if its form closes.
    pub fn for_removal() -> Self {
        Self(Arc::new(State { removal: true, ..State::default() }))
    }

    pub fn is_removal(&self) -> bool {
        self.0.removal
    }

    /// Returns false once the final, synchronous keyring and store write has started.
    pub fn cancel(&self) -> bool {
        match self.0.phase.compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {
                self.0.cancelled.notify_one();
                true
            }
            Err(phase) => phase == CANCELLED,
        }
    }

    pub(crate) async fn run<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            _ = self.0.cancelled.notified() => None,
            result = work => Some(result),
        }
    }

    pub(super) fn commit(&self) -> Result<(), EngineError> {
        self.0
            .phase
            .compare_exchange(PENDING, COMMITTING, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| EngineError::Invalid("Sign-in cancelled.".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_wins_even_when_login_is_already_ready() {
        let old = SetupAttempt::default();
        assert!(old.cancel());
        assert_eq!(old.run(async { true }).await, None);
        assert!(old.commit().is_err());
        let new = SetupAttempt::default();
        assert_ne!(old, new);
        new.commit().unwrap();
        assert!(!new.cancel());
    }
}
