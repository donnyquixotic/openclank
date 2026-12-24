//! Admitting an offered read call and running it. The call's path is
//! resolved and decided: an excluded path is denied, and one outside the
//! workspace asks unless the user allowed its directory for the session. The
//! intent is recorded, then the tool runs on its own thread, and the outcome
//! says how the read ended.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::approval::Offer;
use super::inbox::Woke;
use super::{Session, SessionError, error_message};
use crate::permissions::Rules;
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, ForSession, JsonObject, Op, RecordBody, ToolIntent,
    ToolOutcome, ToolStatus,
};
use crate::tools::{FileTools, ReadCall, ReadFailure, ReadTool, Stop, Stopped};
use crate::workspace::Location;

/// What a read produced: its bounded result, or why it has none.
type ReadResult = Result<String, ReadFailure>;

/// What the model is told of a call that reaches an excluded path; it names
/// no path, so an exclusion discloses nothing.
const EXCLUDED: &str = "The requested path is excluded from file tools.";

/// What the model is told of a call the turn stopped before it ran.
pub(super) const STOPPING: &str = "The turn ended before this call could run.";

const CANCELLED: &str = "The call was cancelled.";

/// Whether later calls of the output may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ran {
    Finished,
    Stopped,
}

/// What a read's decision is.
#[derive(Clone, Copy)]
enum ReadVerdict {
    Allowed,
    /// Outside the workspace, in a directory not yet allowed for the session.
    Outside,
    Excluded,
}

/// Runs the read tool `call` names at `location`.
fn run(
    files: &FileTools,
    call: &ReadCall,
    location: &Location,
    rules: &Rules,
    stop: &Stop,
) -> ReadResult {
    let exclusions = rules.exclusions();
    match call {
        ReadCall::Read(args) => files.read(args, location, exclusions, stop),
        ReadCall::List(_) => files.list(location, exclusions, stop),
        ReadCall::Glob(args) => files.glob(args, location, exclusions, stop),
        ReadCall::Grep(args) => files.grep(args, location, exclusions, stop),
    }
}

/// An admitted read's tool and validated call, with the arguments its
/// intent records verbatim.
pub(super) struct Admitted {
    pub(super) op: Op,
    pub(super) tool: ReadTool,
    pub(super) args: JsonObject,
    pub(super) call: ReadCall,
}

impl Session {
    /// Decides and runs `admitted` with `files`, writing its decision,
    /// intent and outcome.
    pub(super) async fn run_read(
        &mut self,
        files: Arc<FileTools>,
        admitted: Admitted,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let Admitted {
            op,
            tool,
            args,
            call,
        } = admitted;
        let rules = Arc::clone(&self.rules);
        let located = files.workspace().locate(call.path());
        let verdict = match &located {
            Ok(location) if files.workspace().is_excluded(location, rules.exclusions()) => {
                ReadVerdict::Excluded
            }
            Ok(location) if !location.inside() && !self.reads_allowed(location) => {
                ReadVerdict::Outside
            }
            Ok(_) | Err(_) => ReadVerdict::Allowed,
        };
        match (verdict, &located) {
            (ReadVerdict::Excluded, _) => {
                let reason = Some(DenyReason::SecretExclusion);
                self.finish_call(op, ToolStatus::Denied, reason, None, 0, EXCLUDED)?;
                return Ok(Ran::Finished);
            }
            (ReadVerdict::Outside, Ok(location)) => {
                let display = format!(
                    "{} {} (outside the workspace)",
                    tool.name(),
                    location.shown()
                );
                let directory = location.directory().display().to_string();
                let scope = Offer::ForSession(ForSession::Reads { directory });
                if let Err(settled) = self.approve(op, display, "", scope, false, cancel).await? {
                    return Ok(settled.into());
                }
            }
            _ => {}
        }
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: tool.name().to_owned(),
            args,
            sandbox: None,
        }))?;
        if cancel.is_cancelled() {
            self.stopped(op, Stopped::Cancelled, &tool.timed_out(), 0)?;
            return Ok(Ran::Stopped);
        }
        let path = call.path().to_owned();
        let started = Instant::now();
        let result = match located {
            Ok(location) => {
                let stop = Stop::new(cancel.clone(), started + tool.timeout());
                self.on_worker(cancel, move || run(&files, &call, &location, &rules, &stop))
                    .await?
            }
            Err(error) => Err(ReadFailure::Io(error)),
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.finish_read(op, tool, &path, result, elapsed)
    }

    /// Whether the user allowed reads beneath `location`'s directory for the
    /// rest of the session.
    fn reads_allowed(&self, location: &Location) -> bool {
        self.skills.holds(location.path())
            || self
                .outside_reads
                .iter()
                .any(|directory| location.path().starts_with(directory))
    }

    /// Waits for a worker's message while serving the front-end; a cancel
    /// reaches the worker through its stop, so it does not end the wait.
    pub(super) async fn wait_for<T>(
        &mut self,
        cancel: &CancellationToken,
        receiver: &mut oneshot::Receiver<T>,
    ) -> Result<T, SessionError> {
        loop {
            match self
                .inbound_or(|cx| Pin::new(&mut *receiver).poll(cx))
                .await
            {
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel))?,
                Woke::Other(message) => return message.map_err(|_| SessionError::ToolWorker),
                Woke::Cancelled => {}
            }
        }
    }

    /// Writes the outcome of a read of `path` that ran.
    fn finish_read(
        &mut self,
        op: Op,
        tool: ReadTool,
        path: &str,
        result: ReadResult,
        duration_ms: u64,
    ) -> Result<Ran, SessionError> {
        let (class, message) = match result {
            Ok(text) => {
                self.finish_call(op, ToolStatus::Ok, None, None, duration_ms, &text)?;
                return Ok(Ran::Finished);
            }
            Err(ReadFailure::Stopped(stopped)) => {
                self.stopped(op, stopped, &tool.timed_out(), duration_ms)?;
                return Ok(Ran::Stopped);
            }
            Err(ReadFailure::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                (ErrorClass::Io, format!("{path} does not exist."))
            }
            Err(ReadFailure::Io(error)) => (
                ErrorClass::Io,
                format!("Could not read {path}: {}.", error.kind()),
            ),
            Err(ReadFailure::Failed(text)) => (ErrorClass::Execution, text),
        };
        let message = error_message(&self.redactor, &message);
        let error = ErrorInfo {
            class,
            message: message.clone(),
        };
        self.finish_call(
            op,
            ToolStatus::Error,
            None,
            Some(error),
            duration_ms,
            &message,
        )?;
        Ok(Ran::Finished)
    }

    /// Writes the outcome of a read or fetch that was stopped, or of any call
    /// cancelled before it ran; `timed_out` is what the model is told if it
    /// reached its limit.
    pub(super) fn stopped(
        &mut self,
        op: Op,
        stopped: Stopped,
        timed_out: &str,
        duration_ms: u64,
    ) -> Result<(), SessionError> {
        let (status, class, text) = match stopped {
            Stopped::Cancelled => (ToolStatus::Cancelled, ErrorClass::Cancelled, CANCELLED),
            Stopped::TimedOut => (ToolStatus::Timeout, ErrorClass::Timeout, timed_out),
        };
        let error = ErrorInfo {
            class,
            message: text.to_owned(),
        };
        self.finish_call(op, status, None, Some(error), duration_ms, text)
    }

    /// Writes the outcome of a call that does not run.
    pub(super) fn not_executed(
        &mut self,
        op: Op,
        reason: Option<DenyReason>,
        text: &str,
    ) -> Result<(), SessionError> {
        self.finish_call(op, ToolStatus::NotExecuted, reason, None, 0, text)
    }

    /// Writes an outcome that names no process or edit.
    pub(super) fn finish_call(
        &mut self,
        op: Op,
        status: ToolStatus,
        reason: Option<DenyReason>,
        error: Option<ErrorInfo>,
        duration_ms: u64,
        text: &str,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status,
            reason,
            error,
            exit: None,
            duration_ms,
            result: text.to_owned(),
            edit: None,
        }))?;
        Ok(())
    }
}
