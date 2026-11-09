//! Admitting an offered edit or write and running it. A worker prepares the
//! call from metadata and the target's bytes; after the inbox is drained,
//! every spelling it classified is checked against the latest restrictions
//! before anything about the path is published. A change that cannot apply
//! settles before any decision. An allowed change then waits for the
//! worktree lock and, holding it, is checked again, revalidated, made
//! durable as an intent and only then installed.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING, intent_hash};
use super::change_display::change_display;
use super::write_worker::{Found, Prepared, WriteWorker};
use super::{Session, SessionError, error_message};
use crate::frontend::EventKind;
use crate::permissions::{Spelling, file_denial};
use crate::record::{
    AppliedSandbox, ContentHash, Decision, EditClass, EditOutcome, ErrorClass, ErrorInfo,
    JsonObject, Op, PermissionDecided, PolicyDenial, RecordBody, SandboxKind, Spill, ToolIntent,
    ToolOutcome, ToolStatus, Touched,
};
use crate::tools::{
    Change, InstallFailure, LockFailure, Stop, Stopped, WriteBackend, WriteCall, WriteFailure,
};

/// The reason an edit's decision gives when the mode allows it.
const ALLOWED: &str = "Edit-class tool allowed.";

/// What the model is told when the worktree lock stays busy; used for lock
/// contention only.
const LOCKED: &str = "The worktree is locked by another session; try again.";

const CANCELLED: &str = "Edit cancelled.";

const TIMED_OUT: &str = "Edit timed out.";

/// What the model is told when preparation or revalidation ran out of time.
const TIMED_OUT_BEFORE: &str = "The edit timed out before it could run; nothing was written.";

/// An admitted edit or write, with the arguments its intent records verbatim.
pub(super) struct AdmittedWrite {
    pub(super) op: Op,
    pub(super) args: JsonObject,
    pub(super) call: WriteCall,
}

/// How a call that did not reach its intent was settled.
enum Settled {
    /// Its outcome is written; the next call may run.
    Finished,
    /// The turn is stopping; the stopping row is written.
    Stopped,
}

impl From<Settled> for Ran {
    fn from(settled: Settled) -> Self {
        match settled {
            Settled::Finished => Self::Finished,
            Settled::Stopped => Self::Stopped,
        }
    }
}

impl Session {
    /// Prepares, decides and runs `admitted` on `backend`, writing its
    /// decision, intent and outcome.
    pub(super) async fn run_write(
        &mut self,
        backend: Arc<dyn WriteBackend>,
        admitted: AdmittedWrite,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let AdmittedWrite { op, args, call } = admitted;
        let began = Instant::now();
        let stop = Stop::new(cancel.clone(), began + call.tool().timeout());
        let mut worker =
            WriteWorker::spawn(backend, call.clone(), stop).map_err(SessionError::ToolThread)?;
        let Prepared { spellings, found } = self.wait_for(cancel, worker.prepared()).await?;
        let change = match self.admit(op, &call, &spellings, found, began, cancel)? {
            Ok(change) => change,
            Err(settled) => {
                worker.finish();
                return Ok(settled.into());
            }
        };
        self.decide_edit(op, None)?;
        let display = change_display(&self.redactor, &change.display);
        self.emit(EventKind::Change { op, display });
        let launched = self
            .launch(op, &call, &spellings, &worker, began, cancel)
            .await?;
        if let Err(settled) = launched {
            worker.finish();
            return Ok(settled.into());
        }
        let intent = self.write_intent(op, &call, args, &change);
        self.append(RecordBody::ToolIntent(intent))?;
        let started = Instant::now();
        if cancel.is_cancelled() {
            worker.finish();
            self.write_outcome(stopped(op, Stopped::Cancelled, CANCELLED.to_owned(), 0))?;
            return Ok(Ran::Stopped);
        }
        let installed = self.wait_for(cancel, &mut worker.install()).await;
        worker.finish();
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (outcome, ran) = installed_outcome(op, &change, installed?, elapsed);
        self.write_outcome(outcome)?;
        Ok(ran)
    }

    /// The rows between preparation and the decision: the drain, the live
    /// check, then a failure preparation found. Returns the change when the
    /// call goes on.
    fn admit(
        &mut self,
        op: Op,
        call: &WriteCall,
        spellings: &[Spelling],
        found: Found,
        began: Instant,
        cancel: &CancellationToken,
    ) -> Result<Result<Change, Settled>, SessionError> {
        // Commands that already arrived act first, so a cancel or a
        // restriction published while the call was prepared applies here.
        self.drain_inbox(Some(cancel))?;
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(Err(Settled::Stopped));
        }
        let found = match found {
            Found::Denied(denial) => Err(denial),
            Found::Failed(failure) => Ok(Err(failure)),
            Found::Ready(change) => Ok(Ok(change)),
        };
        // A restriction wins over a failure, whose text could name the path.
        match found.and_then(|found| self.restricted(spellings).map_or(Ok(found), Err)) {
            Err(denial) => {
                self.decide_edit(op, Some(denial))?;
                self.deny(op, denial)?;
                Ok(Err(Settled::Finished))
            }
            Ok(Err(failure)) => self.failed(op, call, failure, began).map(Err),
            Ok(Ok(change)) => Ok(Ok(change)),
        }
    }

    /// The launch boundary: the worktree lock within a budget that starts
    /// now that the decision is final, then, holding it, the final check
    /// against the latest restrictions and the revalidation, with no
    /// restriction published between the last check and the intent. Every
    /// failure keeps the decision and adds no second one.
    async fn launch(
        &mut self,
        op: Op,
        call: &WriteCall,
        spellings: &[Spelling],
        worker: &WriteWorker,
        began: Instant,
        cancel: &CancellationToken,
    ) -> Result<Result<(), Settled>, SessionError> {
        let stop = Stop::new(cancel.clone(), Instant::now() + call.tool().timeout());
        let locked = self.wait_for(cancel, &mut worker.lock(stop)).await?;
        if let Err(failure) = locked {
            return self.not_locked(op, call, &failure, began).map(Err);
        }
        let mut revalidated = false;
        loop {
            self.drain_inbox(Some(cancel))?;
            if cancel.is_cancelled() {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Err(Settled::Stopped));
            }
            let checked = self.live.seq;
            if let Some(denial) = self.restricted(spellings) {
                self.deny(op, denial)?;
                return Ok(Err(Settled::Finished));
            }
            if !revalidated {
                if let Err(failure) = self.wait_for(cancel, &mut worker.revalidate()).await? {
                    return self.failed(op, call, failure, began).map(Err);
                }
                revalidated = true;
            }
            // Only waiting on the worker serves the front-end, so once no
            // restriction was published since the check, none can be
            // before the intent.
            if self.live.seq == checked {
                return Ok(Ok(()));
            }
        }
    }

    /// The first restriction a spelling reaches under the latest policy.
    fn restricted(&self, spellings: &[Spelling]) -> Option<PolicyDenial> {
        spellings
            .iter()
            .find_map(|spelling| file_denial(&self.live.policy, &self.redactor, spelling))
    }

    /// Writes the call's one permission decision: denied for `denial`, and
    /// otherwise allowed, as the mode that offered the call allows edits.
    fn decide_edit(&mut self, op: Op, denial: Option<PolicyDenial>) -> Result<(), SessionError> {
        let (decision, reason) = match denial {
            Some(denial) => (Decision::Deny, denied_text(denial)),
            None => (Decision::Allow, ALLOWED),
        };
        self.append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision,
            rule: Some(None),
            reason: reason.to_owned(),
            deny_reason: Some(denial),
            policy: self.policy,
            live_policy: self.live_policy(),
        }))?;
        Ok(())
    }

    /// Writes the denial of a call with class-only text: it names no path.
    fn deny(&mut self, op: Op, denial: PolicyDenial) -> Result<(), SessionError> {
        self.write_outcome(ToolOutcome {
            status: ToolStatus::Denied,
            reason: Some(denial.into()),
            ..outcome(op, denied_text(denial).to_owned())
        })
    }

    /// Settles a call whose change cannot apply, before its intent: the
    /// stopping row for a cancel, and otherwise one pre-execution error
    /// naming the cause.
    fn failed(
        &mut self,
        op: Op,
        call: &WriteCall,
        failure: WriteFailure,
        began: Instant,
    ) -> Result<Settled, SessionError> {
        let (message, class) = match failure {
            WriteFailure::Stopped(Stopped::Cancelled) => {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Settled::Stopped);
            }
            WriteFailure::Stopped(Stopped::TimedOut) => (TIMED_OUT_BEFORE.to_owned(), None),
            WriteFailure::Edit { class, message } => (message, Some(class)),
            WriteFailure::Refused(message) => (message, None),
            WriteFailure::Io(error) => (
                format!("Could not read {}: {}.", call.path(), error.kind()),
                None,
            ),
        };
        self.pre_execution(op, &message, class, began)?;
        Ok(Settled::Finished)
    }

    /// Settles a call whose worktree lock was not taken.
    fn not_locked(
        &mut self,
        op: Op,
        call: &WriteCall,
        failure: &LockFailure,
        began: Instant,
    ) -> Result<Settled, SessionError> {
        let message = match failure {
            LockFailure::Cancelled => {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Settled::Stopped);
            }
            LockFailure::Busy => LOCKED.to_owned(),
            LockFailure::Io(error) => format!(
                "Could not lock the worktree to change {}: {}.",
                call.path(),
                error.kind()
            ),
        };
        self.pre_execution(op, &message, None, began)?;
        Ok(Settled::Finished)
    }

    /// Writes the one outcome of a failure found before the intent, timed
    /// from when preparation began.
    fn pre_execution(
        &mut self,
        op: Op,
        message: &str,
        class: Option<EditClass>,
        began: Instant,
    ) -> Result<(), SessionError> {
        let message = error_message(&self.redactor, message);
        self.write_outcome(ToolOutcome {
            status: ToolStatus::Error,
            error: Some(ErrorInfo {
                class: ErrorClass::PreExecution,
                message: message.clone(),
            }),
            duration_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            edit: class.map(|class| EditOutcome { class }),
            ..outcome(op, message)
        })
    }

    /// The intent of an edit or a write, bound to the session's worktree.
    fn write_intent(
        &self,
        op: Op,
        call: &WriteCall,
        args: JsonObject,
        change: &Change,
    ) -> ToolIntent {
        let cwd = self.writer.worktree().to_owned();
        let tool = call.tool();
        let preimage_hash = change.preimage.as_ref().map(|preimage| &preimage.hash);
        ToolIntent {
            op,
            tool: tool.name().to_owned(),
            intent_hash: intent_hash(
                tool.name(),
                &args,
                &cwd,
                preimage_hash,
                &change.observed_absent,
            ),
            args: Spill::Inline(args),
            cwd,
            preimage: Some(change.preimage.clone()),
            after: Some(change.after.clone()),
            observed_absent: change.observed_absent.clone(),
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: false,
                signals_scoped: Some(false),
            },
            read_execution: None,
            env_policy: ContentHash::of(b"{}"),
            timeout_ms: u64::try_from(tool.timeout().as_millis()).unwrap_or(u64::MAX),
            policy: self.policy,
            child: Some(None),
            child_budget_usd: Some(None),
        }
    }

    fn write_outcome(&mut self, outcome: ToolOutcome) -> Result<(), SessionError> {
        self.append(RecordBody::ToolOutcome(outcome))?;
        Ok(())
    }
}

/// What the model is told of a denial, naming the restriction and no path.
const fn denied_text(denial: PolicyDenial) -> &'static str {
    match denial {
        PolicyDenial::SecretExclusion => "The requested path is excluded from file tools.",
        PolicyDenial::ProtectedPath => {
            "The requested path is protected and is never written; change files elsewhere."
        }
        PolicyDenial::CredentialInArguments => {
            "The requested path carries a credential and was refused."
        }
        PolicyDenial::Rule => "A rule denies this call.",
    }
}

/// The outcome of a call that settled with `result` and nothing else.
const fn outcome(op: Op, result: String) -> ToolOutcome {
    ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(result),
        capture: None,
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    }
}

/// The outcome of a call stopped after its intent, nothing installed.
fn stopped(op: Op, stopped: Stopped, message: String, duration_ms: u64) -> ToolOutcome {
    let (status, class) = match stopped {
        Stopped::Cancelled => (ToolStatus::Cancelled, ErrorClass::Cancelled),
        Stopped::TimedOut => (ToolStatus::Timeout, ErrorClass::Timeout),
    };
    ToolOutcome {
        status,
        error: Some(ErrorInfo {
            class,
            message: message.clone(),
        }),
        duration_ms,
        ..outcome(op, message)
    }
}

/// The outcome of an install, and whether later calls of the output run.
fn installed_outcome(
    op: Op,
    change: &Change,
    installed: Result<String, InstallFailure>,
    duration_ms: u64,
) -> (ToolOutcome, Ran) {
    let touched = || {
        Some(vec![Touched {
            path: change.path().to_owned(),
            before: change
                .preimage
                .as_ref()
                .map(|preimage| preimage.hash.clone()),
            after: Some(change.after.hash.clone()),
            mode_before: change.preimage.as_ref().and_then(|preimage| preimage.mode),
            mode_after: Some(change.after.mode),
        }])
    };
    let failed = |class: ErrorClass, message: String| ToolOutcome {
        status: ToolStatus::Error,
        error: Some(ErrorInfo {
            class,
            message: message.clone(),
        }),
        duration_ms,
        ..outcome(op, message)
    };
    let outcome = match installed {
        Ok(result) => ToolOutcome {
            duration_ms,
            touched: touched(),
            edit: Some(EditOutcome {
                class: EditClass::Applied,
            }),
            ..outcome(op, result)
        },
        Err(InstallFailure::Stale(message)) => ToolOutcome {
            edit: Some(EditOutcome {
                class: EditClass::Stale,
            }),
            ..failed(ErrorClass::Execution, message)
        },
        Err(InstallFailure::Execution(message)) => failed(ErrorClass::Execution, message),
        Err(InstallFailure::Io { message, installed }) => ToolOutcome {
            touched: if installed { touched() } else { None },
            ..failed(ErrorClass::Io, message)
        },
        Err(InstallFailure::Stopped {
            stopped: kind,
            message,
        }) => {
            let message = if message.is_empty() {
                match kind {
                    Stopped::Cancelled => CANCELLED.to_owned(),
                    Stopped::TimedOut => TIMED_OUT.to_owned(),
                }
            } else {
                message
            };
            return (stopped(op, kind, message, duration_ms), Ran::Stopped);
        }
    };
    (outcome, Ran::Finished)
}
