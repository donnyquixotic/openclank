//! Thread-local test scopes separate directory-intent syscalls from generic catalog entry lookups.

use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;

thread_local! { static OPENS: Cell<Option<OpenCounts>> = const { Cell::new(None) }; }

/// Attempted native opens, independent of lookup success or the selected object's eventual kind.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct OpenCounts {
    /// Calls whose flags require a directory, including failed calls.
    pub(crate) directories: u64,
    /// Catalog entry/whole-path lookups that can select directories, files or links.
    pub(crate) entries: u64,
}

impl OpenCounts {
    /// Includes every generic attempt conservatively, even when its kind is unknown after failure.
    pub(crate) const fn directory_upper_bound(self) -> u64 {
        self.directories.saturating_add(self.entries)
    }
}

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
            count.set(Some(OpenCounts::default()));
            Ok(Self { owner: PhantomData })
        })
    }

    /// Returns only directory-intent attempts; generic catalog lookups require `finish_counts`.
    pub(crate) fn finish(self) -> Result<u64, CounterError> {
        self.finish_counts().map(|counts| counts.directories)
    }

    /// Consumes the scope with both native syscall categories, including unsuccessful lookups.
    pub(crate) fn finish_counts(self) -> Result<OpenCounts, CounterError> {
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
        if let Some(mut value) = count.get() {
            value.directories = value.directories.saturating_add(1);
            count.set(Some(value));
        }
    });
}

pub(in crate::filesystem::identity) fn record_entry() {
    OPENS.with(|count| {
        if let Some(mut value) = count.get() {
            value.entries = value.entries.saturating_add(1);
            count.set(Some(value));
        }
    });
}
