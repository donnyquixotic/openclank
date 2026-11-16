//! Admitting an offered edit or write and running it. The call's path is
//! resolved and checked: a protected or excluded path is denied. The change
//! is computed from the file as it is now; a change that cannot apply settles
//! before any decision. The mode then decides, and a path outside the
//! workspace asks every time. The file's earlier content is kept for undo,
//! the intent is recorded, and only then is the change saved.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING, intent_hash};
use super::change_display::change_display;
use super::{Session, SessionError, error_message};
use crate::frontend::EventKind;
use crate::record::{
    AppliedSandbox, ContentHash, Decision, EditClass, ErrorClass, ErrorInfo, ForSession,
    JsonObject, Op, PermissionDecided, PermissionMode, PolicyDenial, RecordBody, SandboxKind,
    Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{Change, FileTools, Stopped, WriteCall, WriteFailure, WriteTool};
use outcome::saved_outcome;

/// The reason an edit's decision gives when the mode allows it.
const ALLOWED: &str = "Edit-class tool allowed.";

/// The reason when an answer at a prompt this session allowed edits.
const ALLOWED_AT_PROMPT: &str = "Edit-class tool allowed by the mode chosen at a prompt.";

/// The reason when the mode asks.
const ASKS: &str = "Edit-class tool asks.";

/// The reason when the path lies outside the workspace.
const OUTSIDE: &str = "Edit outside the workspace asks.";

const CANCELLED: &str = "Edit cancelled.";

/// What a result adds when the path's contents could not be kept for undo.
const UNDO_UNAVAILABLE: &str =
    "Undo is unavailable for this path: it holds a credential, which is never stored.";

/// An admitted edit or write, with the arguments its intent records verbatim.
pub(super) struct AdmittedWrite {
    pub(super) op: Op,
    pub(super) args: JsonObject,
    pub(super) call: WriteCall,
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
    Outside,
    Denied(PolicyDenial),
}

impl Session {
    /// Decides and runs `admitted` with `files`, writing its decision,
    /// intent and outcome.
    pub(super) async fn run_write(
        &mut self,
        files: Arc<FileTools>,
        admitted: AdmittedWrite,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let AdmittedWrite { op, args, call } = admitted;
        let tool = call.tool();
        let began = Instant::now();
        let location = match files.workspace().locate(call.path()) {
            Ok(location) => location,
            Err(error) => return self.failed(op, &call, error.into(), began).map(Into::into),
        };
        let denial = if files.workspace().is_protected(&location) {
            Some(PolicyDenial::ProtectedPath)
        } else if files
            .workspace()
            .is_excluded(&location, &self.read_exclusions())
        {
            Some(PolicyDenial::SecretExclusion)
        } else {
            None
        };
        if let Some(denial) = denial {
            self.decide_edit(op, Verdict::Denied(denial))?;
            self.deny(op, denial)?;
            return Ok(Ran::Finished);
        }
        let prepared = {
            let (files, call, location) = (Arc::clone(&files), call.clone(), location.clone());
            self.on_worker(cancel, move || files.prepare(&call, &location))
                .await?
        };
        let change = match prepared {
            Ok(change) => change,
            Err(failure) => return self.failed(op, &call, failure, began).map(Into::into),
        };
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(Ran::Stopped);
        }
        let hash = self.change_hash(tool, &args, &change);
        let display = change_display(&self.redactor, change.display());
        let verdict = if location.inside() {
            self.edit_verdict()
        } else {
            Verdict::Outside
        };
        self.decide_edit(op, verdict)?;
        let for_session = match verdict {
            Verdict::Asks => Some(Some(ForSession::Edits)),
            Verdict::Outside => Some(None),
            Verdict::Allowed(_) | Verdict::Denied(_) => None,
        };
        match for_session {
            Some(for_session) => {
                if let Err(settled) = self
                    .approve(op, &hash, display, for_session, cancel)
                    .await?
                {
                    return Ok(settled.into());
                }
            }
            None => self.emit(EventKind::Change { op, display }),
        }
        let undo = match self.baseline(op, &call, &change, began)? {
            Ok(undo) => undo,
            Err(settled) => return Ok(settled.into()),
        };
        let intent = self.write_intent(op, tool, args, &change, hash);
        self.append(RecordBody::ToolIntent(intent))?;
        if cancel.is_cancelled() {
            self.write_outcome(stopped(op))?;
            return Ok(Ran::Stopped);
        }
        let started = Instant::now();
        let (change, saved) = self
            .on_worker(cancel, move || {
                let saved = files.save(&change);
                (change, saved)
            })
            .await?;
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = saved_outcome(&self.redactor, op, &change, saved, elapsed, undo);
        if outcome.status == ToolStatus::Ok {
            self.touched_this_turn
                .insert(change.recorded().to_owned(), change.after().hash);
        }
        self.write_outcome(outcome)?;
        Ok(Ran::Finished)
    }

    /// Publishes the undo baseline of `change`, the content its existing
    /// file holds, before its intent, unless the file is as this turn's own
    /// last write left it. Returns the note a result adds when undo is
    /// unavailable for the path; a baseline that cannot be stored refuses the
    /// call before its intent.
    fn baseline(
        &mut self,
        op: Op,
        call: &WriteCall,
        change: &Change,
        began: Instant,
    ) -> Result<Result<Option<&'static str>, Settled>, SessionError> {
        let Some(before) = change.before() else {
            return Ok(Ok(None));
        };
        if self.touched_this_turn.get(change.recorded()) == Some(&ContentHash::of(before)) {
            return Ok(Ok(None));
        }
        if self.redactor.finds_credential_bytes(before) {
            return Ok(Ok(Some(UNDO_UNAVAILABLE)));
        }
        match self.writer.publish_baseline(before)? {
            Ok(_) => Ok(Ok(None)),
            Err(error) => {
                let failure = WriteFailure::Refused(format!(
                    "Could not store the undo baseline for {}: {}; nothing was written.",
                    call.path(),
                    error.kind()
                ));
                self.failed(op, call, failure, began).map(Err)
            }
        }
    }

    /// What the turn's mode decides about an edit inside the workspace:
    /// allowed under auto-edit and full-auto, or once an answer at a prompt
    /// allowed edits, and asked about otherwise. Read-only offers no edit,
    /// so it never decides one.
    fn edit_verdict(&self) -> Verdict {
        match self.snapshot.policy.mode {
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
            Verdict::Outside => (Decision::Ask, OUTSIDE, None),
            Verdict::Denied(denial) => (Decision::Deny, denied_text(denial), Some(denial)),
        };
        self.append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision,
            rule: Some(None),
            reason: reason.to_owned(),
            deny_reason: Some(denial),
            policy: self.snapshot.seq,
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

    /// Settles a call whose change cannot apply, before its intent, with
    /// one pre-execution error naming the cause.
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
            WriteFailure::Stopped(Stopped::TimedOut) => (
                "The edit timed out before it could run; nothing was written.".to_owned(),
                None,
            ),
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

    /// Writes the one outcome of a failure found before the intent, timed
    /// from when the call began.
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
            edit: class.map(|class| crate::record::EditOutcome { class }),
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
            preimage: Some(change.preimage()),
            after: Some(change.after()),
            observed_absent: change.observed_absent(),
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: false,
                signals_scoped: Some(false),
            },
            read_execution: None,
            env_policy: ContentHash::of(b"{}"),
            timeout_ms: u64::try_from(tool.timeout().as_millis()).unwrap_or(u64::MAX),
            policy: self.snapshot.seq,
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
            change.preimage().map(|preimage| preimage.hash).as_ref(),
            &change.observed_absent(),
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

/// The outcome of a call cancelled after its intent, nothing saved.
fn stopped(op: Op) -> ToolOutcome {
    ToolOutcome {
        status: ToolStatus::Cancelled,
        error: Some(ErrorInfo {
            class: ErrorClass::Cancelled,
            message: CANCELLED.to_owned(),
        }),
        ..outcome(op, CANCELLED.to_owned())
    }
}

mod outcome;
