//! Launching an approved command: it is prepared, its intent is written and
//! synced, and only then does it run. Its process and outcome are recorded
//! as the worker reports them.

use std::pin::Pin;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING, intent_hash};
use super::inbox::Woke;
use super::shell_worker::{Event, Worker};
use super::supervisor::Cause;
use super::{Session, SessionError, error_message};
use crate::capture::{CaptureError, PreparedCapture};
use crate::frontend::EventKind;
use crate::record::{
    AppliedSandbox, ErrorClass, ErrorInfo, JsonObject, Op, OutputStream, ProcessStarted,
    RecordBody, SandboxKind, Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::command::{CommandBackend, CommandFailure, ReleasedCommand};
use crate::tools::{ShellCall, Stop, Stopped};

impl Session {
    /// Prepares `call`, syncs its intent, and runs it.
    pub(super) async fn launch_shell(
        &mut self,
        op: Op,
        backend: std::sync::Arc<dyn CommandBackend>,
        args: JsonObject,
        call: &ShellCall,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let stop = Stop::new(cancel.clone(), Instant::now() + call.timeout());
        let prepared = match backend.prepare(call, &stop) {
            Ok(prepared) => prepared,
            Err(error) => return self.shell_failure(op, &error),
        };
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(Ran::Stopped);
        }
        let cwd = self.writer.worktree().to_owned();
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: "shell".into(),
            intent_hash: intent_hash("shell", &args, &cwd, None, &[]),
            args: Spill::Inline(args),
            cwd,
            preimage: Some(None),
            after: None,
            observed_absent: vec![],
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: true,
                signals_scoped: Some(false),
            },
            read_execution: None,
            env_policy: prepared.env_policy().clone(),
            timeout_ms: u64::try_from(prepared.timeout().as_millis()).unwrap_or(u64::MAX),
            policy: self.policy_seq,
            child: Some(None),
            child_budget_usd: Some(None),
        }))?;
        self.writer.sync_pending()?;
        let mut worker = Worker::spawn(prepared, self.writer.capture_context(), cancel.clone())
            .map_err(SessionError::ToolThread)?;
        let result = self.wait_shell(op, &mut worker, cancel).await;
        if result.is_err() {
            cancel.cancel();
        }
        worker.finish();
        result
    }

    /// Serves input while the command runs, recording its process when it
    /// starts.
    async fn wait_shell(
        &mut self,
        op: Op,
        worker: &mut Worker,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        loop {
            let event = match self
                .inbound_or(|cx| Pin::new(worker.events()).poll_recv(cx))
                .await
            {
                Woke::Inbound(inbound) => {
                    self.handle(inbound, Some(cancel))?;
                    continue;
                }
                Woke::Cancelled => continue,
                Woke::Other(event) => event.ok_or(SessionError::ToolWorker)?,
            };
            match event {
                Event::Started(supervisor, pgid, ack) => {
                    self.append(RecordBody::ProcessStarted(ProcessStarted {
                        op,
                        supervisor,
                        pgid,
                    }))?;
                    self.writer.sync_pending()?;
                    ack.send(true).map_err(|_| SessionError::ToolWorker)?;
                }
                Event::Finished(Ok(released)) => return self.release_shell(op, *released),
                Event::Finished(Err(error)) => return self.shell_failure(op, &error),
            }
        }
    }

    /// Settles pre-spawn failures; an unreaped supervisor always leaves the intent open.
    fn shell_failure(&mut self, op: Op, failure: &CommandFailure) -> Result<Ran, SessionError> {
        let (status, class) = match failure {
            CommandFailure::Wait(kind) => return self.halt_supervisor(op, Cause::Wait(*kind)),
            CommandFailure::NoExitAfterKill => {
                return self.halt_supervisor(op, Cause::NoExitAfterKill);
            }
            CommandFailure::Abandoned => return Err(SessionError::ToolWorker),
            CommandFailure::Stopped(Stopped::Cancelled) => {
                (ToolStatus::Cancelled, ErrorClass::Cancelled)
            }
            CommandFailure::Stopped(Stopped::TimedOut) => {
                (ToolStatus::Timeout, ErrorClass::Timeout)
            }
            CommandFailure::Preparation(_) => (ToolStatus::Error, ErrorClass::PreExecution),
            CommandFailure::Spawn(_) => (ToolStatus::Error, ErrorClass::Io),
        };
        let message = error_message(&self.redactor, &failure.to_string());
        self.settle(
            op,
            status,
            None,
            Some(ErrorInfo {
                class,
                message: message.clone(),
            }),
            0,
            &message,
        )?;
        Ok(
            if matches!(status, ToolStatus::Cancelled | ToolStatus::Timeout) {
                Ran::Stopped
            } else {
                Ran::Finished
            },
        )
    }

    /// Publishes captures and execution facts only after the adapter consumed its supervisor exit.
    fn release_shell(&mut self, op: Op, released: ReleasedCommand) -> Result<Ran, SessionError> {
        let mut message = released.message;
        let stdout = self.capture_or_failed(released.stdout, "stdout", &mut message)?;
        let stderr = self.capture_or_failed(released.stderr, "stderr", &mut message)?;
        let stdout = self
            .writer
            .reserve_capture(op, OutputStream::Stdout, stdout)?
            .publish();
        let stderr = self
            .writer
            .reserve_capture(op, OutputStream::Stderr, stderr)?
            .publish();
        let message = error_message(&self.redactor, &message);
        let outcome = ToolOutcome {
            op,
            status: released.status,
            reason: None,
            error: released.error.map(|error| ErrorInfo {
                class: error.class,
                message: error_message(&self.redactor, &error.message),
            }),
            exit: released.exit,
            duration_ms: u64::try_from(released.duration.as_millis()).unwrap_or(u64::MAX),
            result: Spill::Inline(message),
            capture: None,
            touched: None,
            process: Some(released.process),
            edit: None,
            envelope: None,
        };
        let appended = self
            .writer
            .append_captured_outcome(outcome, stdout, stderr)?;
        self.records.push(appended.appended.record.clone());
        self.emit(EventKind::Record(Box::new(appended.appended)));
        if released.process.ownership == crate::record::Ownership::Unknown {
            self.hold_ownership(op)?;
            Ok(Ran::Ownership)
        } else if matches!(released.status, ToolStatus::Cancelled | ToolStatus::Timeout) {
            Ok(Ran::Stopped)
        } else {
            Ok(Ran::Finished)
        }
    }

    /// Keeps a stream preparation failure separate from the already established execution account.
    fn capture_or_failed(
        &self,
        captured: Result<PreparedCapture, CaptureError>,
        stream: &str,
        message: &mut String,
    ) -> Result<PreparedCapture, SessionError> {
        match captured {
            Ok(captured) => Ok(captured),
            Err(error) => {
                message.push(' ');
                message.push_str(stream);
                message.push_str(" capture preparation failed: ");
                message.push_str(&error.to_string());
                message.push('.');
                Ok(self.writer.capture_context().collector()?.fail()?)
            }
        }
    }
}
