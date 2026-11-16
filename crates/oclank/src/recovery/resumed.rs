//! The recovered session behind the recovery screen: its records settled by
//! resume, and the policy it is recorded to run under from here.

use std::sync::Arc;

use oclank_core::record::{
    Action, ConfigSource, Effects, Layout, PermissionMode, Policy, PolicyPublicationError,
    ReconcileEntry, ReconcileError, Record, RecordBody, ResumeError, ResumedSession, Shutdown,
    ShutdownReason, resume,
};
use oclank_core::redact::Redactor;

/// Why a session could not be recovered at all.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RecoverError {
    #[error(transparent)]
    Selection(#[from] crate::store::selection::Error),
    #[error(transparent)]
    Record(#[from] ResumeError),
}

/// A recovered session, and the failure to publish its policy, if any.
pub(crate) struct Recovered {
    session: ResumedSession,
    failure: Option<PolicyPublicationError>,
}

/// Recovers the session in `layout` and records its policy: the recorded
/// mode, or ask where that was full-auto, since this build has no sandbox.
pub(crate) fn recover(
    effects: &Arc<dyn Effects>,
    redactor: &Arc<Redactor>,
    layout: &Layout,
) -> Result<Recovered, RecoverError> {
    crate::store::selection::root(effects.as_ref(), layout)?;
    let mut session = resume(
        effects,
        redactor,
        layout,
        &crate::filesystem::recovery::RecoveryInspector,
    )?;
    let mode = match session
        .replay
        .policy
        .as_ref()
        .map(|(_, policy)| policy.mode)
    {
        Some(PermissionMode::FullAuto) | None => PermissionMode::Ask,
        Some(mode) => mode,
    };
    let failure = session
        .publish_policy(Policy {
            mode,
            sandbox: crate::launch::sandbox(),
            no_sandbox_flag: false,
            source: ConfigSource::Resume,
        })
        .err();
    Ok(Recovered { session, failure })
}

impl Recovered {
    /// The recovered session's records, as written.
    pub(crate) const fn records(&self) -> &[Record] {
        self.session.records()
    }

    /// What resume settled and left to the user.
    pub(crate) const fn recovery(&self) -> &ResumedSession {
        &self.session
    }

    /// Applies the user's answer to one listed entry.
    pub(crate) fn reconcile(
        &mut self,
        entry: &ReconcileEntry,
        action: Action<'_>,
    ) -> Result<(), ReconcileError> {
        self.session.reconcile(entry, action)?;
        self.session.sync_pending()?;
        Ok(())
    }

    /// The failure to publish the policy, after which nothing else is done.
    pub(crate) const fn failure(&self) -> Option<&PolicyPublicationError> {
        self.failure.as_ref()
    }

    /// Ends recovery, leaving every unsettled entry for the next one.
    pub(crate) fn shutdown(mut self) -> Result<(), ResumeError> {
        if !matches!(
            self.records().last().map(|record| &record.body),
            Some(RecordBody::Shutdown(_))
        ) {
            self.session.append(RecordBody::Shutdown(Shutdown {
                reason: ShutdownReason::Quit,
            }))?;
        }
        self.session.sync_pending()?;
        Ok(())
    }
}
