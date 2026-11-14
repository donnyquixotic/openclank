//! Record recovery stays inspectable when fresh source authority or continuation is unavailable.

use std::io;
use std::path::Path;
use std::sync::Arc;

use oclank_core::record::{
    Action, ConfigSource, Effects, GitUpgradeError, Layout, PermissionMode, PolicyPublicationError,
    ReconcileEntry, ReconcileError, Record, RecordBody, ResumeError, ResumedSession, Shutdown,
    ShutdownReason, Writer, resume_with_stores,
};
use oclank_core::redact::Redactor;

use super::grants::Stores;
use super::load::{self, Activity, Context, Current, Deferred, Question};
use super::resume_scope::{ResumedScope, ScopeFailure};
use super::start::{Consent, Diagnostic, StartError};
use crate::repository::Binding;
use oclank_core::permissions::source_load::same_policy_settings as unchanged;

/// Root selection and record recovery fail before fresh authority is available.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RecoverError {
    #[error(transparent)]
    Selection(#[from] crate::store::selection::Error),
    #[error(transparent)]
    Record(#[from] ResumeError),
}

/// Fresh source metadata is separate from reconciliation and transient boundary consent.
struct Authority {
    commands: oclank_core::permissions::CommandRules,
    binding: Binding,
    max_mode: PermissionMode,
    diagnostics: Vec<Diagnostic>,
    deferred: Option<Deferred>,
}

/// Typed source, publication and continuation failures preserve record recovery.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error(transparent)]
    Scope(#[from] ScopeFailure),
    #[error(transparent)]
    Sources(#[from] StartError),
    #[error(transparent)]
    Upgrade(#[from] GitUpgradeError),
    #[error(transparent)]
    Publication(#[from] PolicyPublicationError),
    #[error(transparent)]
    Record(#[from] ResumeError),
    #[error("pending grants prevent fresh authority")]
    PendingGrants,
    #[error("recovery work or deferred source completion still prevents continuation")]
    Continuation,
}

/// Owns the recovered records even when source selection or publication failed.
pub(crate) struct Recovered {
    session: ResumedSession,
    authority: Result<Authority, Failure>,
    warning: Option<StartError>,
}

/// A checked writer handoff still leaves conversation restoration to the recovery interface.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Continuing a recovered conversation is unavailable in this build"
    )
)]
pub(crate) struct Continuation {
    pub(crate) commands: oclank_core::permissions::CommandRules,
    pub(crate) writer: Writer,
    pub(crate) binding: Binding,
    pub(crate) max_mode: PermissionMode,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) warning: Option<StartError>,
}

/// Recovers records and pending grants, then independently validates and publishes fresh authority.
pub(crate) fn recover(
    effects: &Arc<dyn Effects>,
    redactor: &Arc<Redactor>,
    layout: &Layout,
    data: &Path,
    mut confirm: impl FnMut(&Question) -> io::Result<Consent>,
) -> Result<Recovered, RecoverError> {
    crate::store::selection::root(effects.as_ref(), layout)?;
    let sandbox = crate::launch::sandbox();
    let stores = Stores {
        data,
        redactor,
        mode: PermissionMode::Ask,
        sandbox: &sandbox,
    };
    let mut session = resume_with_stores(
        effects,
        redactor,
        layout,
        &crate::filesystem::recovery::RecoveryInspector,
        &stores,
    )?;
    let authority = establish(&mut session, data, redactor, &mut confirm);
    let mut recovered = Recovered {
        session,
        authority,
        warning: None,
    };
    recovered.complete_boundary(data, redactor, confirm);
    Ok(recovered)
}

/// Fresh authority is assembled after record-only settlement, within the recorded scope.
fn establish(
    session: &mut ResumedSession,
    data: &Path,
    redactor: &Redactor,
    confirm: impl FnMut(&Question) -> io::Result<Consent>,
) -> Result<Authority, Failure> {
    let scope = ResumedScope::discover(session.records(), data, redactor)?;
    if !session.pending_grants.is_empty() {
        return Err(Failure::PendingGrants);
    }
    let previous = session.replay.policy.as_ref().map(|(_, policy)| policy);
    let recorded_mode = previous.map_or(PermissionMode::Ask, |policy| policy.mode);
    // This invocation has neither a full-auto sandbox probe nor an exemption flag.
    let mode = if recorded_mode == PermissionMode::FullAuto {
        PermissionMode::Ask
    } else {
        recorded_mode
    };
    let sandbox = crate::launch::sandbox();
    let context = Context {
        mode,
        sandbox: &sandbox,
        current: previous.map(|policy| Current {
            policy,
            max_mode: None,
        }),
        activity: if safe(session) {
            Activity::SafeBoundary
        } else {
            Activity::Active
        },
    };
    let result = load::complete(
        data,
        scope.binding.sources().as_ref(),
        &context,
        redactor,
        None,
        confirm,
    );
    if matches!(&result, Err(StartError::Refused)) {
        session.append(RecordBody::Shutdown(Shutdown {
            reason: ShutdownReason::Quit,
        }))?;
    }
    let mut ready = result?;
    ready.loaded.policy.lowered_from =
        (ready.loaded.policy.mode != recorded_mode).then_some(recorded_mode);
    if let Some(git) = scope.git_upgrade {
        session.upgrade_git(git)?;
    }
    session.publish_policy(ready.loaded.policy)?;
    Ok(Authority {
        commands: ready.loaded.commands,
        binding: scope.binding,
        max_mode: ready.loaded.max_mode,
        diagnostics: ready.loaded.diagnostics,
        deferred: ready.deferred,
    })
}

impl Recovered {
    /// Borrows the complete recovered root transcript, including failure prefixes.
    pub(crate) const fn records(&self) -> &[Record] {
        self.session.records()
    }

    /// Borrows recovery state while retaining ownership of its writer.
    pub(crate) const fn recovery(&self) -> &ResumedSession {
        &self.session
    }

    /// Applies an existing record-only action without exposing arbitrary record publication.
    pub(crate) fn reconcile(
        &mut self,
        entry: &ReconcileEntry,
        action: Action<'_>,
    ) -> Result<(), ReconcileError> {
        self.session.reconcile(entry, action)?;
        self.session.sync_pending()?;
        Ok(())
    }

    /// Reports a source or publication failure independently of reconciliation barriers.
    pub(crate) fn failure(&self) -> Option<&Failure> {
        self.authority.as_ref().err()
    }

    /// Reports a deferred-load warning without changing the published policy.
    pub(crate) const fn warning(&self) -> Option<&StartError> {
        self.warning.as_ref()
    }

    /// Ends record-only recovery while retaining every unresolved operation.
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

    /// Completes only accepted deferred work; source refusal retains the published policy.
    pub(crate) fn complete_boundary(
        &mut self,
        data: &Path,
        redactor: &Redactor,
        confirm: impl FnMut(&Question) -> io::Result<Consent>,
    ) {
        if !safe(&self.session) {
            return;
        }
        let Ok(authority) = &mut self.authority else {
            return;
        };
        let Some(deferred) = authority.deferred.take() else {
            return;
        };
        let Some((_, policy)) = &self.session.replay.policy else {
            self.authority = Err(Failure::Continuation);
            return;
        };
        let sandbox = crate::launch::sandbox();
        let context = Context {
            mode: policy.mode,
            sandbox: &sandbox,
            current: Some(Current {
                policy,
                max_mode: Some(authority.max_mode),
            }),
            activity: Activity::SafeBoundary,
        };
        let ready = match load::complete(
            data,
            authority.binding.sources().as_ref(),
            &context,
            redactor,
            Some(&deferred),
            confirm,
        ) {
            Ok(ready) => ready,
            Err(error) => {
                self.warning = Some(error);
                return;
            }
        };
        if !unchanged(policy, &ready.loaded.policy) {
            let mut policy = ready.loaded.policy;
            policy.source = ConfigSource::RulesFile;
            if let Err(error) = self.session.append(RecordBody::Policy(policy)) {
                self.authority = Err(Failure::Record(error));
                return;
            }
        }
        authority.commands = ready.loaded.commands;
        authority.max_mode = ready.loaded.max_mode;
        for diagnostic in ready.loaded.diagnostics {
            if !authority.diagnostics.contains(&diagnostic) {
                authority.diagnostics.push(diagnostic);
            }
        }
        authority.deferred = ready.deferred;
        self.warning = None;
    }

    /// Refuses handoff until fresh authority, reconciliation and deferred completion all succeed.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Continuing a recovered conversation is unavailable in this build"
        )
    )]
    pub(crate) fn into_ready(self) -> Result<Continuation, Failure> {
        let authority = self.authority?;
        if !safe(&self.session) || authority.deferred.is_some() {
            return Err(Failure::Continuation);
        }
        Ok(Continuation {
            commands: authority.commands,
            writer: self.session.into_writer(),
            binding: authority.binding,
            max_mode: authority.max_mode,
            diagnostics: authority.diagnostics,
            warning: self.warning,
        })
    }
}

/// Core recovery ends interrupted turns and lists unsettled work; unclosed grants also defer a boundary.
fn safe(session: &ResumedSession) -> bool {
    session.reconcile.is_empty()
        && session.pending_grants.is_empty()
        && session.grants.iter().all(|grant| session.records().iter().any(|record| {
            matches!(&record.body, RecordBody::Policy(policy) if policy.from_answer == Some(grant.answer))
        }))
}

#[cfg(test)]
#[cfg(unix)]
mod tests;

#[cfg(test)]
#[cfg(not(unix))]
mod unsupported;
