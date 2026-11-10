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
use crate::permissions::{FileRestrictions, Spelling, file_denial};
use crate::record::{
    AppliedSandbox, ContentHash, Decision, EditClass, EditOutcome, ErrorClass, ErrorInfo,
    JsonObject, Op, PermissionDecided, PermissionMode, PolicyDenial, RecordBody, SandboxKind, Seq,
    Spill, ToolIntent, ToolOutcome, ToolStatus, Touched,
};
use crate::redact::Redactor;
use crate::tools::{
    Change, InstallFailure, LockFailure, Stop, Stopped, WriteBackend, WriteCall, WriteFailure,
    WriteTool,
};

/// The reason an edit's decision gives when the mode allows it.
const ALLOWED: &str = "Edit-class tool allowed.";

/// The reason when an answer at a prompt this turn allowed edits.
const ALLOWED_AT_PROMPT: &str = "Edit-class tool allowed by the mode chosen at a prompt this turn.";

/// The reason when the mode asks.
const ASKS: &str = "Edit-class tool asks.";

/// What the model is told when the worktree lock stays busy; used for lock
/// contention only.
const LOCKED: &str = "The worktree is locked by another session; try again.";

const CANCELLED: &str = "Edit cancelled.";

const TIMED_OUT: &str = "Edit timed out.";

/// What a result adds when the path's contents could not be kept for undo.
const UNDO_UNAVAILABLE: &str =
    "Undo is unavailable for this path: it holds a credential, which is never stored.";

/// What the model is told when preparation or revalidation ran out of time.
const TIMED_OUT_BEFORE: &str = "The edit timed out before it could run; nothing was written.";

/// An admitted edit or write, with the arguments its intent records verbatim.
pub(super) struct AdmittedWrite {
    pub(super) op: Op,
    pub(super) args: JsonObject,
    pub(super) call: WriteCall,
}

/// What every row before an intent reports a call by.
#[derive(Clone, Copy)]
struct Pending<'a> {
    op: Op,
    /// The requested spelling, which a failure's message names.
    path: &'a str,
    /// When preparation began, which a pre-execution outcome is timed from.
    began: Instant,
}

/// How a call that did not reach its intent was settled.
pub(super) enum Settled {
    /// Its outcome is written; the next call may run.
    Finished,
    /// The turn is stopping; the stopping row is written.
    Stopped,
    /// A quit left its prompt open, with no outcome, for resume to expire.
    Unanswered,
}

impl From<Settled> for Ran {
    fn from(settled: Settled) -> Self {
        match settled {
            Settled::Finished => Self::Finished,
            Settled::Stopped | Settled::Unanswered => Self::Stopped,
        }
    }
}

/// The one permission decision an edit gets.
#[derive(Clone, Copy)]
enum Verdict {
    /// With the reason the decision gives.
    Allowed(&'static str),
    Asks,
    Denied(PolicyDenial),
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
        let (tool, path) = (call.tool(), call.path().to_owned());
        let pending = Pending {
            op,
            path: &path,
            began: Instant::now(),
        };
        let stop = Stop::new(cancel.clone(), pending.began + tool.timeout());
        let restrictions =
            FileRestrictions::new(Arc::clone(&self.live.policy), Arc::clone(&self.redactor));
        let mut worker = WriteWorker::spawn(backend, call, restrictions, stop)
            .map_err(SessionError::ToolThread)?;
        let Prepared { spellings, found } = self.wait_for(cancel, worker.prepared()).await?;
        let change = match self.admit(&pending, &spellings, found, cancel)? {
            Ok(change) => change,
            Err(settled) => {
                worker.finish();
                return Ok(settled.into());
            }
        };
        let hash = self.change_hash(tool, &args, &change);
        let display = change_display(&self.redactor, &change.display);
        let verdict = self.edit_verdict();
        self.decide_edit(op, verdict)?;
        match verdict {
            Verdict::Asks => {
                if let Err(settled) = self.approve(op, &hash, display, cancel).await? {
                    worker.finish();
                    return Ok(settled.into());
                }
            }
            Verdict::Allowed(_) | Verdict::Denied(_) => {
                self.emit(EventKind::Change { op, display });
            }
        }
        let launched = match self
            .launch(&pending, tool, &spellings, &worker, cancel)
            .await?
        {
            Ok(preimage) => self.baseline(&pending, &change, preimage)?,
            Err(settled) => Err(settled),
        };
        let undo = match launched {
            Ok(undo) => undo,
            Err(settled) => {
                worker.finish();
                return Ok(settled.into());
            }
        };
        let intent = self.write_intent(op, tool, args, &change, hash);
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
        let (outcome, ran) =
            installed_outcome(&self.redactor, op, &change, installed?, elapsed, undo);
        for touched in outcome.touched.iter().flatten() {
            if let Some(after) = &touched.after {
                self.touched_this_turn
                    .insert(touched.path.clone(), after.clone());
            }
        }
        self.write_outcome(outcome)?;
        Ok(ran)
    }

    /// The rows between preparation and the decision: the drain, the live
    /// check, then a failure preparation found. Returns the change when the
    /// call goes on.
    fn admit(
        &mut self,
        pending: &Pending<'_>,
        spellings: &[Spelling],
        found: Found,
        cancel: &CancellationToken,
    ) -> Result<Result<Change, Settled>, SessionError> {
        let op = pending.op;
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
                self.decide_edit(op, Verdict::Denied(denial))?;
                self.deny(op, denial)?;
                Ok(Err(Settled::Finished))
            }
            Ok(Err(failure)) => self.failed(pending, failure).map(Err),
            Ok(Ok(change)) => Ok(Ok(change)),
        }
    }

    /// The launch boundary: the worktree lock within a budget that starts
    /// now that the decision is final, then, holding it, the final check
    /// against the latest restrictions and the revalidation. Waiting on the
    /// worker serves the front-end, so what it reports is published only
    /// after a restriction published meanwhile has been checked, and none
    /// can be published between that check and the intent. Every failure
    /// keeps the decision and adds no second one.
    async fn launch(
        &mut self,
        pending: &Pending<'_>,
        tool: WriteTool,
        spellings: &[Spelling],
        worker: &WriteWorker,
        cancel: &CancellationToken,
    ) -> Result<Result<Option<Vec<u8>>, Settled>, SessionError> {
        let op = pending.op;
        let stop = Stop::new(cancel.clone(), Instant::now() + tool.timeout());
        let locked = self.wait_for(cancel, &mut worker.lock(stop)).await?;
        let mut checked = match self.check_at_launch(op, spellings, cancel)? {
            Ok(checked) => checked,
            // A restriction or a cancel wins over a lock failure.
            Err(settled) => return Ok(Err(settled)),
        };
        if let Err(failure) = locked {
            return self.not_locked(pending, &failure).map(Err);
        }
        let revalidated = self.wait_for(cancel, &mut worker.revalidate()).await?;
        // The wait served the front-end, so a cancel or a restriction that
        // arrived meanwhile acts before what the worker reported.
        loop {
            let latest = match self.check_at_launch(op, spellings, cancel)? {
                Ok(latest) => latest,
                Err(settled) => return Ok(Err(settled)),
            };
            if latest == checked {
                break;
            }
            checked = latest;
        }
        match revalidated {
            Ok(preimage) => Ok(Ok(preimage)),
            Err(failure) => self.failed(pending, failure).map(Err),
        }
    }

    /// Publishes the undo baseline of `change`, the bytes `preimage` its
    /// existing target held at revalidation, before its intent, unless the
    /// file is as this turn's own last write left it. Returns the note a
    /// result adds when undo is unavailable for the path; a baseline that
    /// cannot be stored refuses the call before its intent.
    fn baseline(
        &mut self,
        pending: &Pending<'_>,
        change: &Change,
        preimage: Option<Vec<u8>>,
    ) -> Result<Result<Option<&'static str>, Settled>, SessionError> {
        let Some(observed) = change.preimage() else {
            return Ok(Ok(None));
        };
        if self.touched_this_turn.get(&observed.path) == Some(&observed.hash) {
            return Ok(Ok(None));
        }
        let path = pending.path;
        let failed = |why: &str| {
            WriteFailure::Refused(format!(
                "Could not store the undo baseline for {path}: {why}; nothing was written."
            ))
        };
        let Some(bytes) = preimage else {
            let failure = failed("its contents were not kept");
            return self.failed(pending, failure).map(Err);
        };
        if self.redactor.finds_credential_bytes(&bytes) {
            return Ok(Ok(Some(UNDO_UNAVAILABLE)));
        }
        match self.writer.publish_baseline(&bytes)? {
            Ok(_) => Ok(Ok(None)),
            Err(error) => {
                let failure = failed(&error.kind().to_string());
                self.failed(pending, failure).map(Err)
            }
        }
    }

    /// Drains the inbox, then checks for a cancel and the latest
    /// restrictions; returns the policy checked against when neither stops
    /// the call.
    fn check_at_launch(
        &mut self,
        op: Op,
        spellings: &[Spelling],
        cancel: &CancellationToken,
    ) -> Result<Result<Seq, Settled>, SessionError> {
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
        Ok(Ok(checked))
    }

    /// The first restriction a spelling reaches under the latest policy.
    fn restricted(&self, spellings: &[Spelling]) -> Option<PolicyDenial> {
        spellings
            .iter()
            .find_map(|spelling| file_denial(&self.live.policy, &self.redactor, spelling))
    }

    /// What the turn's mode decides about an edit that passed the live
    /// check: allowed under auto-edit and full-auto, or once an answer at a
    /// prompt this turn allowed edits, and asked about otherwise. Read-only
    /// offers no edit, so it never decides one.
    const fn edit_verdict(&self) -> Verdict {
        match self.mode {
            PermissionMode::AutoEdit | PermissionMode::FullAuto => Verdict::Allowed(ALLOWED),
            PermissionMode::Ask | PermissionMode::ReadOnly if self.relaxed.is_some() => {
                Verdict::Allowed(ALLOWED_AT_PROMPT)
            }
            PermissionMode::Ask | PermissionMode::ReadOnly => Verdict::Asks,
        }
    }

    /// Writes the call's one permission decision.
    fn decide_edit(&mut self, op: Op, verdict: Verdict) -> Result<(), SessionError> {
        let (decision, reason, denial) = match verdict {
            Verdict::Allowed(reason) => (Decision::Allow, reason, None),
            Verdict::Asks => (Decision::Ask, ASKS, None),
            Verdict::Denied(denial) => (Decision::Deny, denied_text(denial), Some(denial)),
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
        pending: &Pending<'_>,
        failure: WriteFailure,
    ) -> Result<Settled, SessionError> {
        let Pending { op, path, began } = *pending;
        let (message, class) = match failure {
            WriteFailure::Stopped(Stopped::Cancelled) => {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Settled::Stopped);
            }
            WriteFailure::Stopped(Stopped::TimedOut) => (TIMED_OUT_BEFORE.to_owned(), None),
            WriteFailure::Edit { class, message } => (message, Some(class)),
            WriteFailure::Refused(message) => (message, None),
            WriteFailure::Io(error) => (format!("Could not read {path}: {}.", error.kind()), None),
        };
        self.pre_execution(op, &message, class, began)?;
        Ok(Settled::Finished)
    }

    /// Settles a call whose worktree lock was not taken.
    fn not_locked(
        &mut self,
        pending: &Pending<'_>,
        failure: &LockFailure,
    ) -> Result<Settled, SessionError> {
        let Pending { op, path, began } = *pending;
        let message = match failure {
            LockFailure::Cancelled => {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Settled::Stopped);
            }
            LockFailure::Busy => LOCKED.to_owned(),
            LockFailure::Io(error) => format!(
                "Could not lock the worktree to change {path}: {}.",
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
        tool: WriteTool,
        args: JsonObject,
        change: &Change,
        intent_hash: ContentHash,
    ) -> ToolIntent {
        ToolIntent {
            op,
            tool: tool.name().to_owned(),
            intent_hash,
            args: Spill::Inline(args),
            cwd: self.writer.worktree().to_owned(),
            preimage: Some(change.preimage().cloned()),
            after: Some(change.after.clone()),
            observed_absent: change.observed_absent().to_vec(),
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

    /// The hash binding the change's intent to its approval: computed once,
    /// so the prompt and the intent carry the same one.
    fn change_hash(&self, tool: WriteTool, args: &JsonObject, change: &Change) -> ContentHash {
        intent_hash(
            tool.name(),
            args,
            self.writer.worktree(),
            change.preimage().map(|preimage| &preimage.hash),
            change.observed_absent(),
        )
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
/// An error's message is bounded as every error record's is, since it
/// cannot spill.
fn installed_outcome(
    redactor: &Redactor,
    op: Op,
    change: &Change,
    installed: Result<String, InstallFailure>,
    duration_ms: u64,
    undo: Option<&str>,
) -> (ToolOutcome, Ran) {
    let touched = || {
        Some(vec![Touched {
            path: change.path().to_owned(),
            before: change.preimage().map(|preimage| preimage.hash.clone()),
            after: Some(change.after.hash.clone()),
            mode_before: change.preimage().and_then(|preimage| preimage.mode),
            mode_after: Some(change.after.mode),
        }])
    };
    let failed = |class: ErrorClass, message: &str| {
        let message = error_message(redactor, message);
        ToolOutcome {
            status: ToolStatus::Error,
            error: Some(ErrorInfo {
                class,
                message: message.clone(),
            }),
            duration_ms,
            ..outcome(op, message)
        }
    };
    let outcome = match installed {
        Ok(result) => ToolOutcome {
            duration_ms,
            touched: touched(),
            edit: Some(EditOutcome {
                class: EditClass::Applied,
            }),
            ..outcome(
                op,
                match undo {
                    Some(note) => format!("{result} {note}"),
                    None => result,
                },
            )
        },
        Err(InstallFailure::Stale(message)) => ToolOutcome {
            edit: Some(EditOutcome {
                class: EditClass::Stale,
            }),
            ..failed(ErrorClass::Execution, &message)
        },
        Err(InstallFailure::Execution(message)) => failed(ErrorClass::Execution, &message),
        Err(InstallFailure::Io { message, installed }) => {
            // Contents that may be installed without a baseline say so.
            let message = match undo {
                Some(note) if installed => format!("{message} {note}"),
                _ => message,
            };
            ToolOutcome {
                touched: if installed { touched() } else { None },
                ..failed(ErrorClass::Io, &message)
            }
        }
        Err(InstallFailure::Stopped(kind, message)) => {
            let message = if message.is_empty() {
                match kind {
                    Stopped::Cancelled => CANCELLED.to_owned(),
                    Stopped::TimedOut => TIMED_OUT.to_owned(),
                }
            } else {
                error_message(redactor, &message)
            };
            return (stopped(op, kind, message, duration_ms), Ran::Stopped);
        }
    };
    (outcome, Ran::Finished)
}
