//! Admitting an offered read call and running it. After the call's
//! arguments pass the tool's schema, a worker prepares it from metadata, the
//! engine decides its permission, makes its intent durable, and only then
//! lets the worker read. A denial or a stop before the intent leaves nothing
//! to recover; after it, the outcome says how the read ended.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::inbox::Woke;
use super::worker::{ReadResult, Worker};
use super::{Session, SessionError, error_message};
use crate::permissions::SecretExclusions;
use crate::record::{
    AppliedSandbox, ContentHash, Decision, DenyReason, ErrorClass, ErrorInfo, JsonObject, Op,
    PathRef, PermissionDecided, PolicyDenial, ReadExecution, RecordBody, SandboxKind, SessionSeq,
    Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{ReadBackend, ReadCall, ReadFailure, ReadTool, Stop, Stopped};

/// The reason an allowed read's decision gives.
const ALLOWED: &str = "Read-class tool allowed.";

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

/// How an admitted read ended for the calls after it: once a read is
/// cancelled or times out, no further call of its output runs, since
/// recovery cannot prove an admission that followed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ran {
    Finished,
    Stopped,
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
    /// Prepares, decides and runs `admitted` on `backend`, writing its
    /// decision, intent and outcome.
    pub(super) async fn run_read(
        &mut self,
        backend: Arc<dyn ReadBackend>,
        admitted: Admitted,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let Admitted {
            op,
            tool,
            args,
            call,
        } = admitted;
        let stop = Stop::new(cancel.clone(), Instant::now() + tool.timeout());
        let mut worker = Worker::spawn(backend, call, self.read_exclusions(), stop)
            .map_err(SessionError::ToolThread)?;
        let excluded = self.wait_for(cancel, worker.excluded()).await?;
        // Commands that already arrived act before the decision, so a cancel
        // sent while the call was prepared stops it here.
        self.drain_inbox(Some(cancel))?;
        if cancel.is_cancelled() {
            worker.abandon();
            self.not_executed(op, None, STOPPING)?;
            return Ok(Ran::Stopped);
        }
        // The intent records only the assembler's screened arguments and the
        // header's validated worktree, so it derives no executable value a
        // credential could have entered; the writer still refuses one.
        self.decide(op, excluded)?;
        if excluded {
            worker.abandon();
            let reason = Some(DenyReason::SecretExclusion);
            self.settle(op, ToolStatus::Denied, reason, None, 0, EXCLUDED)?;
            return Ok(Ran::Finished);
        }
        let intent = self.read_intent(op, tool, args);
        self.append(RecordBody::ToolIntent(intent))?;
        if cancel.is_cancelled() {
            worker.abandon();
            self.stopped(op, Stopped::Cancelled, 0)?;
            return Ok(Ran::Stopped);
        }
        let started = Instant::now();
        let mut dispatched = worker.dispatch();
        let result = self.wait_for(cancel, dispatched.result()).await;
        dispatched.join();
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.settle_read(op, result?, elapsed)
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
            policy: self.policy,
            child: Some(None),
            child_budget_usd: Some(None),
        }
    }

    /// Writes the call's one permission decision: denied when it reaches an
    /// `excluded` path, and otherwise allowed, as the read class is in
    /// every mode.
    fn decide(&mut self, op: Op, excluded: bool) -> Result<(), SessionError> {
        let (decision, reason, denial) = if excluded {
            (
                Decision::Deny,
                EXCLUDED,
                Some(PolicyDenial::SecretExclusion),
            )
        } else {
            (Decision::Allow, ALLOWED, None)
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

    /// A call retains its turn's additions alongside every current live restriction.
    pub(super) fn read_exclusions(&self) -> SecretExclusions {
        let snapshot = self.records.iter().find_map(|record| match &record.body {
            RecordBody::Policy(policy) if record.seq == self.policy => {
                policy.secret_exclusions.as_ref()
            }
            _ => None,
        });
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
