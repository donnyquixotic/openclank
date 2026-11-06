//! Test scopes count attempted directory syscalls on their owning thread, including native errors.

use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;

thread_local! { static OPENS: Cell<Option<u64>> = const { Cell::new(None) }; }

/// Why a test cannot start or finish its directory-open measurement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum CounterError {
    #[error("native directory-open counting scope already active")]
    AlreadyActive,
    #[error("native directory-open counting scope is inactive")]
    Inactive,
}

/// A nontransferable measurement that clears itself on completion, failure or unwind.
pub(crate) struct OpenCountScope {
    owner: PhantomData<Rc<()>>,
}

impl OpenCountScope {
    /// Starts one counter without resetting another active scope.
    pub(crate) fn start() -> Result<Self, CounterError> {
        OPENS.with(|count| {
            if count.get().is_some() {
                return Err(CounterError::AlreadyActive);
            }
            count.set(Some(0));
            Ok(Self { owner: PhantomData })
        })
    }

    /// Consumes the scope and returns every attempted directory open on this thread.
    pub(crate) fn finish(self) -> Result<u64, CounterError> {
        let count = OPENS
            .with(|count| count.replace(None))
            .ok_or(CounterError::Inactive);
        drop(self);
        count
    }
}

impl Drop for OpenCountScope {
    fn drop(&mut self) {
        OPENS.with(|count| count.set(None));
    }
}

pub(super) fn record() {
    OPENS.with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value.saturating_add(1)));
        }
    });
}
