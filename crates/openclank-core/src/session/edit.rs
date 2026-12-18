//! Admitting an offered edit or write and running it. The call's path is
//! resolved and checked: a protected or excluded path is denied. The change
//! is computed from the file as it is now; a change that cannot apply settles
//! before any decision. The mode then decides, and a path outside the
//! workspace asks every time. An approved change is computed again from the
//! file as it is then, by the same rule, so a change made while the prompt
//! waited is kept or refuses the call. The file's earlier content is kept for
//! undo, the intent is synced, and only then is the change saved.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING};
use super::approval::Offer;
use super::change_display::change_display;
use super::{Session, SessionError, error_message};
use crate::frontend::EventKind;
use crate::permissions::Written;
use crate::record::{
    DenyReason, EditClass, ErrorClass, ErrorInfo, FileBefore, ForSession, JsonObject, Op,
    PermissionMode, RecordBody, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{Change, FileTools, WriteCall, WriteFailure};
use crate::workspace::Location;
use outcome::saved_outcome;

const CANCELLED: &str = "Edit cancelled.";

/// What the model is told of a protected path; it names no path.
const PROTECTED: &str =
    "The requested path is protected and is never written; change files elsewhere.";

/// What the model is told of an excluded path; it names no path, so an
/// exclusion discloses nothing.
const EXCLUDED: &str = "The requested path is excluded from file tools.";

/// What the model is told of an edit in read-only mode, which a switch
/// during a turn can leave it to make.
const READ_ONLY: &str = "The session is in read-only mode, so nothing is written.";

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
    /// A quit left its prompt unanswered, with no outcome, which resume
    /// records as not run.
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

/// What the mode and the path decide about an edit.
#[derive(Clone, Copy)]
enum Verdict {
    Allowed,
    Asks,
    Outside,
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
            Some((DenyReason::ProtectedPath, PROTECTED))
        } else if files
            .workspace()
            .is_excluded(&location, self.rules.exclusions())
        {
            Some((DenyReason::SecretExclusion, EXCLUDED))
        } else {
            None
        };
        if let Some((reason, text)) = denial {
            self.write_outcome(ToolOutcome {
                status: ToolStatus::Denied,
                reason: Some(reason),
                ..outcome(op, text.to_owned())
            })?;
            return Ok(Ran::Finished);
        }
        let mut change = match self.prepare(&files, &call, &location, cancel).await? {
            Ok(change) => change,
            Err(failure) => return self.failed(op, &call, failure, began).map(Into::into),
        };
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(Ran::Stopped);
        }
        // Decided once preparation is over, since a switch to read-only can
        // arrive while it runs.
        if self.mode() == PermissionMode::ReadOnly {
            self.write_outcome(ToolOutcome {
                status: ToolStatus::Denied,
                reason: Some(DenyReason::Rule),
                ..outcome(op, READ_ONLY.to_owned())
            })?;
            return Ok(Ran::Finished);
        }
        let display = change_display(&self.redactor, change.display());
        let verdict = if location.inside() {
            self.edit_verdict()
        } else {
            Verdict::Outside
        };
        let offer = match verdict {
            Verdict::Asks => Some(Offer::ForSession(ForSession::Edits)),
            Verdict::Outside => Some(Offer::None),
            Verdict::Allowed => None,
        };
        match offer {
            Some(offer) => {
                if let Err(settled) = self.approve(op, display, "", offer, false, cancel).await? {
                    return Ok(settled.into());
                }
                change = match self.prepare(&files, &call, &location, cancel).await? {
                    Ok(change) => change,
                    Err(failure) => return self.failed(op, &call, failure, began).map(Into::into),
                };
            }
            None => self.emit(EventKind::Change { op, display }),
        }
        if let Err(settled) = self.keep_preimage(op, &call, &change, began)? {
            return Ok(settled.into());
        }
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: tool.name().to_owned(),
            args,
            sandbox: None,
        }))?;
        if cancel.is_cancelled() {
            self.write_outcome(stopped(op))?;
            return Ok(Ran::Stopped);
        }
        let started = Instant::now();
        let rules = Arc::clone(&self.rules);
        let (change, saved) = self
            .on_worker(cancel, move || {
                let saved = files.save(&change, rules.exclusions());
                (change, saved)
            })
            .await?;
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = saved_outcome(&self.redactor, op, &change, saved, elapsed);
        if outcome.status == ToolStatus::Ok {
            let path = change.location().path();
            self.track_created(path, change.before(), change.after());
            self.changed_this_turn.entry(path.to_owned()).or_insert(op);
        }
        self.write_outcome(outcome)?;
        Ok(Ran::Finished)
    }

    /// Computes `call`'s change to the file at `location` from what it holds
    /// now, on a worker thread.
    async fn prepare(
        &mut self,
        files: &Arc<FileTools>,
        call: &WriteCall,
        location: &Location,
        cancel: &CancellationToken,
    ) -> Result<Result<Change, WriteFailure>, SessionError> {
        let (files, call, location) = (Arc::clone(files), call.clone(), location.clone());
        self.on_worker(cancel, move || files.prepare(&call, &location))
            .await
    }

    /// Records what the session's write left at `path`: a new file becomes
    /// one it created, and a file it created stays so only while the write
    /// found it as the session left it, since a command may have replaced
    /// it with other work.
    fn track_created(&mut self, path: &Path, before: Option<&[u8]>, after: &[u8]) {
        let still_ours = match (before, self.created.get(path)) {
            (None, _) => true,
            (Some(before), Some(written)) => Written::of(before) == *written,
            (Some(_), None) => return,
        };
        if still_ours {
            self.created.insert(path.to_owned(), Written::of(after));
        } else {
            self.created.remove(path);
        }
    }

    /// Keeps what `change`'s file holds for undo and records where it is and
    /// whether it exists, before its intent, once per path in a turn: a path
    /// this turn already changed has what it held before the turn kept.
    /// Content that cannot be kept refuses the call before its intent.
    fn keep_preimage(
        &mut self,
        op: Op,
        call: &WriteCall,
        change: &Change,
        began: Instant,
    ) -> Result<Result<(), Settled>, SessionError> {
        if self
            .changed_this_turn
            .contains_key(change.location().path())
        {
            return Ok(Ok(()));
        }
        if let Some(before) = change.before()
            && let Err(error) = self.writer.save_preimage(op, before, None)
        {
            let failure = WriteFailure::Refused(format!(
                "Could not keep {}'s content for undo: {}; nothing was written.",
                call.path(),
                error.kind()
            ));
            return self.failed(op, call, failure, began).map(Err);
        }
        self.append(RecordBody::FileBefore(FileBefore {
            op,
            path: change.location().path().display().to_string(),
            existed: change.before().is_some(),
        }))?;
        Ok(Ok(()))
    }

    /// What the mode decides about an edit inside the workspace: allowed
    /// under auto-edit and full-auto, asked about in ask. Read-only refuses
    /// an edit before it is decided.
    const fn edit_verdict(&self) -> Verdict {
        match self.mode() {
            PermissionMode::AutoEdit | PermissionMode::FullAuto => Verdict::Allowed,
            PermissionMode::Ask | PermissionMode::ReadOnly => Verdict::Asks,
        }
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
            edit: class,
            ..outcome(op, message)
        })
    }

    fn write_outcome(&mut self, outcome: ToolOutcome) -> Result<(), SessionError> {
        self.append(RecordBody::ToolOutcome(outcome))?;
        Ok(())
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
        result,
        edit: None,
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
