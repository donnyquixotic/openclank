//! A `shell` call: the mode and the rules decide whether the command runs,
//! asks or is refused; an approved command's intent is synced, it runs on a
//! worker thread while the session keeps serving input, and its exit status
//! and output are recorded; a background command's run is its own module's. When it asks, the prompt offers "always" with
//! the rules that would let it run from now on.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::Ran;
use super::approval::Offer;
use super::change_display::change_display;
use super::{Session, SessionError, error_message};
use crate::frontend::EventKind;
use crate::permissions::{Decision, decide, decide_outside_sandbox};
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, Exit, JsonObject, Op, PermissionMode, RecordBody, Sandbox,
    ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::command::{AutoRuns, CommandBackend, CommandError};
use crate::tools::{
    CommandOutput, FileTools, MAX_TIMEOUT_S, OutputCollector, ShellCall, Stop, Stopped,
};

impl Session {
    /// Decides and runs `call` in `files`' workspace, writing its intent and
    /// outcome; a background command's outcome says it started.
    pub(super) async fn run_shell(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        files: &FileTools,
        args: JsonObject,
        call: ShellCall,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let locate = |program: &str| backend.locate(program);
        let auto = (self.mode() == PermissionMode::Auto).then(|| backend.auto());
        let inside = match auto {
            Some(Ok(AutoRuns::Sandboxed)) => Some(Sandbox::Sandboxed),
            Some(Ok(AutoRuns::SandboxedWithNetwork)) => Some(Sandbox::SandboxedWithNetwork),
            Some(Ok(AutoRuns::Unsandboxed)) | None => None,
            Some(Err(why)) => {
                self.refuse_unsandboxable(op, &why)?;
                return Ok(Ran::Finished);
            }
        };
        let sandboxed = inside.is_some();
        let context = self.context(files.workspace(), &locate, backend.shell());
        let verdict = if sandboxed && call.outside_sandbox() {
            decide_outside_sandbox(call.command(), &context)
        } else {
            decide(call.command(), &context)
        };
        // What you approve runs as you; an allow rule removes only the
        // prompt.
        let sandbox = inside
            .filter(|_| !call.outside_sandbox() && verdict.decision == Decision::Allow)
            .unwrap_or(Sandbox::Outside);
        let display = change_display(&self.redactor, &format!("$ {}", call.command()));
        match verdict.decision {
            Decision::Deny => {
                let reason = Some(DenyReason::Rule);
                self.finish_call(op, ToolStatus::Denied, reason, None, 0, &verdict.reason)?;
                return Ok(Ran::Finished);
            }
            Decision::Allow => self.emit(EventKind::Change { op, display }),
            Decision::Ask => {
                let offer = if verdict.always.is_empty() || self.rule_files.is_none() {
                    Offer::None
                } else {
                    Offer::Always(verdict.always)
                };
                if let Err(settled) = self
                    .approve(op, display, &verdict.reason, offer, sandboxed, cancel)
                    .await?
                {
                    return Ok(settled.into());
                }
            }
        }
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: ShellCall::NAME.to_owned(),
            args,
            sandbox: Some(sandbox),
        }))?;
        if call.background() {
            self.start_background(op, backend, call, sandbox)?;
            return Ok(Ran::Finished);
        }
        self.run_command(op, backend, call, sandbox, cancel).await
    }

    /// Refuses the command `op` asks for in auto, as the sandbox can't take
    /// it for the reason `why`.
    fn refuse_unsandboxable(&mut self, op: Op, why: &str) -> Result<(), SessionError> {
        const LEAD: &str = "Not run: ";
        let lead = if why.starts_with(LEAD) { "" } else { LEAD };
        let text = format!("{lead}{why}");
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: error_message(&self.redactor, &text),
        };
        self.finish_call(op, ToolStatus::Error, None, Some(error), 0, &text)
    }

    /// Runs the command, and records how it ended.
    async fn run_command(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        call: ShellCall,
        sandbox: Sandbox,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let timed_out = format!(
            "The command reached its {}-second timeout and was stopped. Set timeout_s, at most {MAX_TIMEOUT_S}, for a longer run, or background for a command that doesn't end by itself.",
            call.timeout().as_secs()
        );
        let began = Instant::now();
        let stop = Stop::new(cancel.clone(), began + call.timeout());
        let redactor = Arc::clone(&self.redactor);
        let (ended, output) = self
            .on_worker(cancel, move || {
                let mut output = OutputCollector::new(redactor);
                let ended = backend.run(&call, sandbox, &stop, &mut |bytes| output.push(bytes));
                (ended, output.finish())
            })
            .await?;
        let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.record_command(op, ended, sandbox, &output, &timed_out, duration_ms)
    }

    /// How a command that ran under `op` ended, saving the whole of output
    /// too long to show; `timed_out` is the heading if it reached its
    /// timeout.
    pub(super) fn describe(
        &self,
        op: Op,
        ended: Result<Exit, CommandError>,
        sandbox: Sandbox,
        output: &CommandOutput,
        timed_out: &str,
    ) -> Described {
        let (status, exit, class, mut heading) = ending_in(ended, sandbox, timed_out);
        if let Some(saved) = self.save_cut(op, output) {
            heading = format!("{heading} {saved}");
        }
        let text = if output.shown.is_empty() {
            format!("{heading} No output.")
        } else {
            format!("{heading}\n{}", output.shown)
        };
        Described {
            status,
            exit,
            class,
            heading,
            text,
        }
    }

    /// Saves `output` under `op` when it was cut, saying where it is saved
    /// for `read_output`.
    pub(super) fn save_cut(&self, op: Op, output: &CommandOutput) -> Option<String> {
        let saved = output.saved.as_ref()?;
        Some(match self.writer.save_output(op, saved) {
            Ok(()) if output.saved_whole() => {
                format!("The whole output is saved; read_output with id {op} reads any part of it.")
            }
            Ok(()) => format!(
                "The first 8 MB of the output is saved; read_output with id {op} reads any part of it."
            ),
            Err(failure) => format!("The full output could not be saved: {failure}."),
        })
    }

    /// Writes the outcome of a command that ran: how it ended, then its
    /// output, saving the whole of output too long to show.
    fn record_command(
        &mut self,
        op: Op,
        ended: Result<Exit, CommandError>,
        sandbox: Sandbox,
        output: &CommandOutput,
        timed_out: &str,
        duration_ms: u64,
    ) -> Result<Ran, SessionError> {
        let Described {
            status,
            exit,
            class,
            heading,
            text,
        } = self.describe(op, ended, sandbox, output, timed_out);
        let error = class.map(|class| ErrorInfo {
            class,
            message: error_message(&self.redactor, &heading),
        });
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status,
            reason: None,
            error,
            exit,
            duration_ms,
            result: text,
            edit: None,
        }))?;
        Ok(
            if matches!(status, ToolStatus::Cancelled | ToolStatus::Timeout) {
                Ran::Stopped
            } else {
                Ran::Finished
            },
        )
    }
}

/// How a command ended, as its outcome records it.
pub(super) struct Described {
    status: ToolStatus,
    pub(super) exit: Option<Exit>,
    class: Option<ErrorClass>,
    /// How it ended, in a sentence or two.
    heading: String,
    /// The heading, then the output shown.
    pub(super) text: String,
}

/// As [`ending`], for a command that ran in `sandbox`.
pub(super) fn ending_in(
    ended: Result<Exit, CommandError>,
    sandbox: Sandbox,
    timed_out: &str,
) -> (ToolStatus, Option<Exit>, Option<ErrorClass>, String) {
    let (status, exit, class, mut heading) = ending(ended, timed_out);
    // Said, never guessed at: a failure inside may be the sandbox's.
    if sandbox != Sandbox::Outside && status == ToolStatus::Error && exit.is_some() {
        heading.push_str(" It ran in the sandbox.");
    }
    (status, exit, class, heading)
}

/// How a command's end is recorded: its status, its exit, the class of its
/// error, and the sentence its result starts with.
fn ending(
    ended: Result<Exit, CommandError>,
    timed_out: &str,
) -> (ToolStatus, Option<Exit>, Option<ErrorClass>, String) {
    match ended {
        Ok(Exit::Code(0)) => (
            ToolStatus::Ok,
            Some(Exit::Code(0)),
            None,
            crate::frontend::SUCCEEDED.into(),
        ),
        Ok(exit @ Exit::Code(code)) => (
            ToolStatus::Error,
            Some(exit),
            Some(ErrorClass::Execution),
            format!("Exit code {code}."),
        ),
        Ok(exit @ Exit::Signal(signal)) => (
            ToolStatus::Error,
            Some(exit),
            Some(ErrorClass::Execution),
            format!("Stopped by signal {signal}."),
        ),
        Err(CommandError::Stopped(Stopped::Cancelled)) => (
            ToolStatus::Cancelled,
            None,
            Some(ErrorClass::Cancelled),
            "The command was cancelled and stopped.".into(),
        ),
        Err(CommandError::Stopped(Stopped::TimedOut)) => (
            ToolStatus::Timeout,
            None,
            Some(ErrorClass::Timeout),
            timed_out.to_owned(),
        ),
        Err(CommandError::Start(error)) => (
            ToolStatus::Error,
            None,
            Some(ErrorClass::Io),
            format!("The command could not start: {error}."),
        ),
        Err(CommandError::NotRun(why)) => {
            (ToolStatus::Error, None, Some(ErrorClass::PreExecution), why)
        }
        Err(CommandError::Unconfirmed(cause)) => (
            ToolStatus::Error,
            None,
            Some(ErrorClass::Execution),
            format!(
                "The command's end could not be confirmed ({cause}); a process it started may still be running."
            ),
        ),
    }
}
