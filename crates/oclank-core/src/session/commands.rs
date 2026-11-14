//! The engine task: the commands a front-end sends, between turns and while
//! one runs. Input that arrives during a turn is recorded as queued at once
//! and delivered by the next turn, which starts as soon as the running one
//! ends, so a backlog drains turn by turn, oldest first.

use std::convert::Infallible;
use std::pin::pin;
use std::task::Poll;

use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::sync::CancellationToken;

use super::inbox::{Inbound, Woke};
use super::{Session, SessionError, error_message};
use crate::frontend::{Command, PermissionEvent, Submission};
use crate::record::{
    EngineError, InputState, RecordBody, SessionId, Shutdown, ShutdownReason, TurnEnd,
};

/// What a closed command channel means to a running session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The front-end went away: the running turn is cancelled and the
    /// session ends with `shutdown {quit}`.
    Interactive,
    /// Headless: every input after the first is queued, the input ending
    /// cancels nothing, every queued input is still delivered, and the
    /// session ends with `shutdown {exec_done}`; only a quit cancels.
    Exec,
}

/// How the driver ended after its shutdown record was synced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunCompletion {
    /// The last turn's result, or `None` when no turn ran.
    Completed(Option<TurnEnd>),
    /// Durable unresolved work must be settled at a terminal.
    NeedsReopen(SessionId),
}

/// What a refusal is about, as the `error` record's class names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// Input the session could not record.
    Input,
    /// A model switch.
    Model,
    /// A command or a request this build does not support.
    Unsupported,
    /// An answer no open prompt takes.
    Answer,
}

impl Refusal {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Model => "model",
            Self::Unsupported => "unsupported",
            Self::Answer => "answer",
        }
    }
}

/// The most commands one drain handles: a full channel's worth.
const DRAIN_LIMIT: usize = 64;

impl Session {
    /// Runs the session on `commands` until a quit, sent on the channel or
    /// signalled through `quit`, or until the channel closes as `ending`
    /// says, then syncs `shutdown` and returns the completion state. Headless
    /// unresolved ownership returns `NeedsReopen` without waiting for input.
    /// `quit` stays usable after the channel closes, so a headless
    /// run can still be stopped once its input has ended. Input still queued
    /// after a quit stays queued, for resume to deliver.
    ///
    /// # Errors
    ///
    /// Returns the first error that stops the session, as
    /// [`Session::run_turn`] does; nothing is written after it.
    pub async fn run(
        mut self,
        commands: Receiver<Command>,
        ending: Ending,
        quit: CancellationToken,
    ) -> Result<RunCompletion, SessionError> {
        self.inbox = Some(commands);
        self.quit = Some(quit.clone());
        self.ending = ending;
        let mut last = None;
        loop {
            while !self.quitting && !self.held && self.ready()? {
                match self.run_turn(&quit.child_token()).await {
                    Ok(finished) => last = Some(finished.reason),
                    // Interactively the input waits for the user to fix the
                    // guidance; headless, nobody can, so the run fails.
                    Err(SessionError::Guidance(_)) if self.ending == Ending::Interactive => {
                        self.held = true;
                    }
                    Err(error) => return Err(error),
                }
                self.quitting |= quit.is_cancelled();
                self.drain_inbox(None)?;
            }
            if self.ending == Ending::Exec
                && (self.grant_pending() || super::ownership::pending(&self.fold()?).is_some())
            {
                self.append(RecordBody::Shutdown(Shutdown {
                    reason: ShutdownReason::ExecDone,
                }))?;
                return Ok(RunCompletion::NeedsReopen(self.writer.session()));
            }
            if self.quitting || (self.inbox.is_none() && !self.reload_loading()) {
                break;
            }
            self.idle_source_boundary(&quit.child_token()).await?;
            if self.quitting {
                break;
            }
            if !self.held && self.ready()? {
                continue;
            }
            match self.next_command(&quit).await? {
                Some(command) => self.handle(command, None)?,
                None => self.quitting |= quit.is_cancelled() || self.ending == Ending::Interactive,
            }
            self.drain_inbox(None)?;
        }
        let reason = if self.quitting {
            ShutdownReason::Quit
        } else {
            ShutdownReason::ExecDone
        };
        self.append(RecordBody::Shutdown(Shutdown { reason }))?;
        Ok(RunCompletion::Completed(last))
    }

    /// The next command or the end of the channel, or `None` when `quit`
    /// fires first or the channel already ended.
    async fn next_command(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<Option<Inbound>, SessionError> {
        loop {
            if self.inbox.is_none() && !self.reload_loading() {
                return Ok(None);
            }
            let cancelled = pin!(quit.cancelled());
            match self.woken(cancelled, |_| Poll::<Infallible>::Pending).await {
                Woke::Cancelled => return Ok(None),
                Woke::Inbound(inbound) => return Ok(Some(inbound)),
                Woke::Reload(complete) => self.complete_reload(*complete)?,
                Woke::Other(never) => match never {},
            }
        }
    }

    /// Handles the commands already waiting, at most [`DRAIN_LIMIT`] of
    /// them, so a flood of input cannot hold the session; the rest wait for
    /// the next drain or await. `turn` is the running turn's token, if one
    /// runs.
    pub(super) fn drain_inbox(
        &mut self,
        turn: Option<&CancellationToken>,
    ) -> Result<(), SessionError> {
        for _ in 0..DRAIN_LIMIT {
            let Some(inbox) = self.inbox.as_mut() else {
                break;
            };
            let inbound = match inbox.try_recv() {
                Ok(command) => Inbound::Command(command),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    self.inbox = None;
                    Inbound::Closed
                }
            };
            self.handle(inbound, turn)?;
        }
        Ok(())
    }

    /// Acts on one command, or on the end of the channel, which is a quit or
    /// the end of the input as the session's [`Ending`] says. While a turn
    /// runs, input is queued, and a cancel or a quit ends the turn through
    /// its token.
    pub(super) fn handle(
        &mut self,
        inbound: Inbound,
        turn: Option<&CancellationToken>,
    ) -> Result<(), SessionError> {
        #[cfg(test)]
        self.publish_sent()?;
        let command = match inbound {
            Inbound::Command(command) => command,
            Inbound::Closed if self.ending == Ending::Exec => return Ok(()),
            Inbound::Closed => Command::Quit,
        };
        // Any command is the user acting after a refused turn.
        self.held = false;
        let permission_command = matches!(
            command,
            Command::ReloadPermissions | Command::AnswerPermissions { .. }
        );
        let result = match command {
            Command::Submit(submission) => {
                let headless_later = self.ending == Ending::Exec && self.received_input;
                let state = if turn.is_some() || headless_later || self.grant_pending() {
                    InputState::Queued
                } else {
                    InputState::Immediate
                };
                self.accept(submission, state)
            }
            Command::Cancel => {
                self.cancel_reload();
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Command::Quit => {
                self.cancel_reload();
                self.quitting = true;
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Command::ReloadPermissions => self.reload_permissions(),
            Command::AnswerPermissions { id, accepted } => self.answer_permissions(id, accepted),
            Command::Answer { op, answer } => self.answer_prompt(op, answer),
            Command::AnswerShell { id, answer } => self.answer_shell_prompt(id, answer),
            Command::Acknowledge { op } => self.acknowledge(op),
            Command::SetModel(binding) => self.set_model(binding),
            Command::SetMode(_) => self.refuse(
                Refusal::Unsupported,
                "switching the permission mode is not available in this build",
            ),
            Command::Compact => self.refuse(
                Refusal::Unsupported,
                "compaction is not available in this build",
            ),
        };
        if permission_command {
            self.emit(crate::frontend::EventKind::Permissions(
                PermissionEvent::CommandHandled,
            ));
        }
        result
    }

    /// Records a submission, or tells the user why it was not; input too
    /// large for its record is refused with nothing of it written.
    fn accept(&mut self, submission: Submission, state: InputState) -> Result<(), SessionError> {
        if !submission.attachments.is_empty() || !submission.images.is_empty() {
            return self.refuse(
                Refusal::Input,
                "attachments and images are not available in this build",
            );
        }
        match self.record_input(submission.text, submission.source, state) {
            Ok(_) => {
                self.received_input = true;
                Ok(())
            }
            Err(error @ SessionError::InputTooLarge { .. }) => {
                self.refuse(Refusal::Input, &error.to_string())
            }
            Err(error) => Err(error),
        }
    }

    /// Tells the user, through an `error` record, why a command did nothing,
    /// in a message bounded as every error record's is.
    pub(super) fn refuse(&mut self, class: Refusal, message: &str) -> Result<(), SessionError> {
        let message = error_message(&self.redactor, message);
        self.append(RecordBody::Error(EngineError {
            class: class.as_str().to_owned(),
            message,
            op: None,
        }))?;
        Ok(())
    }
}
