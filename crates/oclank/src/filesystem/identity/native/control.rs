//! Existing deadlines and cancellation bracket individual native identity queries without becoming proof state.

use std::io;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::IdentityError;
use crate::filesystem::identity::VerificationError;

#[derive(Clone, Copy)]
struct Bounded<'operation> {
    deadline: Instant,
    cancel: &'operation CancellationToken,
    #[cfg(all(test, target_os = "linux"))]
    after_query: Option<&'operation dyn Fn()>,
}

/// Original operation controls; absent controls impose no fabricated timeout.
#[derive(Clone, Copy)]
pub(in crate::filesystem::identity) struct VerificationControl<'operation>(
    Option<Bounded<'operation>>,
);

impl<'operation> VerificationControl<'operation> {
    /// Retains the caller's actual deadline and cancellation token.
    pub(in crate::filesystem::identity) const fn bounded(
        deadline: Instant,
        cancel: &'operation CancellationToken,
    ) -> Self {
        Self(Some(Bounded {
            deadline,
            cancel,
            #[cfg(all(test, target_os = "linux"))]
            after_query: None,
        }))
    }

    /// Preserves synchronous APIs that have no operation controls.
    pub(in crate::filesystem::identity) const fn unbounded() -> Self {
        Self(None)
    }

    /// Checks cancellation before the original deadline without refreshing either input.
    pub(in crate::filesystem::identity) fn checkpoint(self) -> Result<(), IdentityError> {
        if let Some(control) = self.0 {
            if control.cancel.is_cancelled() {
                return Err(VerificationError::Cancelled.into());
            }
            if Instant::now() >= control.deadline {
                return Err(VerificationError::TimedOut.into());
            }
        }
        Ok(())
    }

    /// Returns a native result only after its post-query checkpoint; native failure stays first.
    pub(in crate::filesystem::identity) fn query<T>(
        self,
        query: impl FnOnce() -> io::Result<T>,
    ) -> Result<T, IdentityError> {
        self.query_owner(|| query().map_err(IdentityError::from))
    }

    /// Brackets one native query while preserving its owner's error classification.
    pub(in crate::filesystem::identity) fn query_owner<T, E: From<IdentityError>>(
        self,
        query: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        self.checkpoint()?;
        let result = query();
        #[cfg(all(test, target_os = "linux"))]
        if let Some(hook) = self.0.and_then(|control| control.after_query) {
            hook();
        }
        let value = result?;
        self.checkpoint()?;
        Ok(value)
    }

    #[cfg(all(test, target_os = "linux"))]
    /// Applies a test hook after each native result, retaining the actual control inputs.
    pub(in crate::filesystem::identity) fn with_query_hook(
        deadline: Instant,
        cancel: &'operation CancellationToken,
        after_query: &'operation dyn Fn(),
    ) -> Self {
        Self(Some(Bounded {
            deadline,
            cancel,
            after_query: Some(after_query),
        }))
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
