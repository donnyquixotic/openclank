//! Admitting an offered read call and running it. The call's path is
//! resolved and decided: an excluded path is denied, and one outside the
//! workspace asks unless the user allowed its directory for the session. The
//! intent is recorded, then the tool runs on its own thread. A denial or a
//! stop before the intent leaves nothing to recover; after it, the outcome
//! says how the read ended.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::inbox::Woke;
use super::{Session, SessionError, error_message};
use crate::permissions::SecretExclusions;
use crate::record::{
    AppliedSandbox, ContentHash, Decision, DenyReason, ErrorClass, ErrorInfo, ForSession,
    JsonObject, Op, PathRef, PermissionDecided, PolicyDenial, ReadExecution, RecordBody,
    SandboxKind, SessionSeq, Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{FileTools, ReadCall, ReadFailure, ReadTool, Stop, Stopped};
use crate::workspace::Location;

/// The reason an allowed read's decision gives.
const ALLOWED: &str = "Read-class tool allowed.";

/// The reason a read outside the workspace asks.
const OUTSIDE: &str = "Read outside the workspace asks.";

/// What a read produced: its bounded result, or why it has none.
type ReadResult = Result<String, ReadFailure>;

/// What the model is told of a call that reaches an excluded path; it names
/// no path, so an exclusion discloses nothing.
const EXCLUDED: &str = "The requested path is excluded from file tools.";

/// What the model is told of a call the turn stopped before it ran.
pub(super) const STOPPING: &str = "The turn ended before this call could run.";

const CANCELLED: &str = "Read cancelled.";

const TIMED_OUT: &str = "Read timed out.";

/// D3's canonical hash of what an intent is about to do, which binds it to
/// its approval.
pub(super) fn intent_hash(
    tool: &str,
    args: &JsonObject,
    cwd: &str,
    preimage_hash: Option<&ContentHash>,
    observed_absent: &[PathRef],
) -> ContentHash {
    let canonical = json!({
        "args": args,
        "cwd": cwd,
        "observed_absent": observed_absent,
        "preimage_hash": preimage_hash,
        "tool": tool,
    });
    ContentHash::of(canonical.to_string().as_bytes())
}

/// Whether later calls of the output may run, retaining an ownership stop
/// until the turn's cancellation state is final.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ran {
    Finished,
    Stopped,
    Ownership,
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
    exclusions: &SecretExclusions,
    stop: &Stop,
) -> ReadResult {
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
        let exclusions = self.read_exclusions();
        let located = files.workspace().locate(call.path());
        let verdict = match &located {
            Ok(location) if files.workspace().is_excluded(location, &exclusions) => {
                ReadVerdict::Excluded
            }
            Ok(location) if !location.inside() && !self.reads_allowed(location) => {
                ReadVerdict::Outside
            }
            Ok(_) | Err(_) => ReadVerdict::Allowed,
        };
        self.decide(op, verdict)?;
        let intent = self.read_intent(op, tool, args);
        match (verdict, &located) {
            (ReadVerdict::Excluded, _) => {
                let reason = Some(DenyReason::SecretExclusion);
                self.settle(op, ToolStatus::Denied, reason, None, 0, EXCLUDED)?;
                return Ok(Ran::Finished);
            }
            (ReadVerdict::Outside, Ok(location)) => {
                let display = format!(
                    "{} {} (outside the workspace)",
                    tool.name(),
                    location.shown()
                );
                let directory = location.directory().display().to_string();
                let scope = Some(ForSession::Reads { directory });
                if let Err(settled) = self
                    .approve(op, &intent.intent_hash, display, scope, cancel)
                    .await?
                {
                    return Ok(settled.into());
                }
            }
            _ => {}
        }
        self.append(RecordBody::ToolIntent(intent))?;
        if cancel.is_cancelled() {
            self.stopped(op, Stopped::Cancelled, 0)?;
            return Ok(Ran::Stopped);
        }
        let started = Instant::now();
        let result = match located {
            Ok(location) => {
                let stop = Stop::new(cancel.clone(), started + tool.timeout());
                self.on_worker(cancel, move || {
                    run(&files, &call, &location, &exclusions, &stop)
                })
                .await?
            }
            Err(error) => Err(ReadFailure::Io(error)),
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.settle_read(op, result, elapsed)
    }

    /// Whether the user allowed reads beneath `location`'s directory for the
    /// rest of the session.
    fn reads_allowed(&self, location: &Location) -> bool {
        self.outside_reads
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
                Woke::Reload(complete) => self.complete_reload(*complete)?,
            }
        }
    }

    /// The intent of an in-process read, bound to the session's worktree.
    fn read_intent(&self, op: Op, tool: ReadTool, args: JsonObject) -> ToolIntent {
        let cwd = self.writer.worktree().to_owned();
        ToolIntent {
            op,
            tool: tool.name().to_owned(),
            intent_hash: intent_hash(tool.name(), &args, &cwd, None, &[]),
            args: Spill::Inline(args),
            cwd,
            preimage: Some(None),
            after: None,
            observed_absent: Vec::new(),
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: false,
                signals_scoped: Some(false),
            },
            read_execution: Some(ReadExecution::InProcess),
            env_policy: ContentHash::of(b"{}"),
            timeout_ms: u64::try_from(tool.timeout().as_millis()).unwrap_or(u64::MAX),
            policy: self.snapshot.seq,
            child: Some(None),
            child_budget_usd: Some(None),
        }
    }

    /// Writes the call's one permission decision.
    fn decide(&mut self, op: Op, verdict: ReadVerdict) -> Result<(), SessionError> {
        let (decision, reason, denial) = match verdict {
            ReadVerdict::Excluded => (
                Decision::Deny,
                EXCLUDED,
                Some(PolicyDenial::SecretExclusion),
            ),
            ReadVerdict::Outside => (Decision::Ask, OUTSIDE, None),
            ReadVerdict::Allowed => (Decision::Allow, ALLOWED, None),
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

    /// A call retains its turn's additions alongside every current live restriction.
    pub(super) fn read_exclusions(&self) -> SecretExclusions {
        let snapshot = self.snapshot.policy.secret_exclusions.as_ref();
        match (snapshot, self.live.policy.secret_exclusions.as_ref()) {
            (Some(snapshot), Some(live)) => snapshot.union(live),
            (Some(exclusions), None) | (None, Some(exclusions)) => exclusions.clone(),
            (None, None) => SecretExclusions::default(),
        }
    }

    /// The policy a decision's restrictions were checked against: the
    /// latest published one.
    pub(super) const fn live_policy(&self) -> SessionSeq {
        SessionSeq {
            session: self.writer.session(),
            seq: self.live.seq,
        }
    }

    /// Writes the outcome of a read that ran.
    fn settle_read(
        &mut self,
        op: Op,
        result: ReadResult,
        duration_ms: u64,
    ) -> Result<Ran, SessionError> {
        let (class, message) = match result {
            Ok(text) => {
                self.settle(op, ToolStatus::Ok, None, None, duration_ms, &text)?;
                return Ok(Ran::Finished);
            }
            Err(ReadFailure::Stopped(stopped)) => {
                self.stopped(op, stopped, duration_ms)?;
                return Ok(Ran::Stopped);
            }
            Err(ReadFailure::Io(error)) => (ErrorClass::Io, error.kind().to_string()),
            Err(ReadFailure::Failed(text)) => (ErrorClass::Execution, text),
        };
        let message = error_message(&self.redactor, &message);
        let error = ErrorInfo {
            class,
            message: message.clone(),
        };
        self.settle(
            op,
            ToolStatus::Error,
            None,
            Some(error),
            duration_ms,
            &message,
        )?;
        Ok(Ran::Finished)
    }

    /// Writes the outcome of a read that was stopped after its intent.
    fn stopped(&mut self, op: Op, stopped: Stopped, duration_ms: u64) -> Result<(), SessionError> {
        let (status, class, text) = match stopped {
            Stopped::Cancelled => (ToolStatus::Cancelled, ErrorClass::Cancelled, CANCELLED),
            Stopped::TimedOut => (ToolStatus::Timeout, ErrorClass::Timeout, TIMED_OUT),
        };
        let error = ErrorInfo {
            class,
            message: text.to_owned(),
        };
        self.settle(op, status, None, Some(error), duration_ms, text)
    }

    /// Writes the call's outcome that settles it without running it.
    pub(super) fn not_executed(
        &mut self,
        op: Op,
        reason: Option<DenyReason>,
        text: &str,
    ) -> Result<(), SessionError> {
        self.settle(op, ToolStatus::NotExecuted, reason, None, 0, text)
    }

    /// Writes an outcome that names no process, capture or edit.
    pub(super) fn settle(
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
            result: Spill::Inline(text.to_owned()),
            capture: None,
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }))?;
        Ok(())
    }
}
