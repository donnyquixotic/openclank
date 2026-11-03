//! The engine task: the commands a front-end sends, between turns and while
//! one runs. Input that arrives during a turn is recorded as queued at once
//! and delivered by the next turn, which starts as soon as the running one
//! ends, so a backlog drains turn by turn, oldest first.

use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::frontend::{Command, Submission};
use crate::record::{EngineError, InputState, RecordBody, Shutdown, ShutdownReason};

impl Session {
    /// Runs the session on `commands` until the front-end quits or drops its
    /// sender, then writes `shutdown`. Input still queued stays queued, for
    /// resume to deliver.
    ///
    /// # Errors
    ///
    /// Returns the first error that stops the session, as
    /// [`Session::run_turn`] does; nothing is written after it.
    pub async fn run(mut self, commands: Receiver<Command>) -> Result<(), SessionError> {
        self.inbox = Some(commands);
        while !self.quitting {
            let command = self.next_command().await;
            self.handle(command, None)?;
            self.drain_inbox(None)?;
            while !self.quitting && !self.fold()?.queued_inputs.is_empty() {
                self.run_turn(&CancellationToken::new()).await?;
                self.drain_inbox(None)?;
            }
        }
        self.append(RecordBody::Shutdown(Shutdown {
            reason: ShutdownReason::Quit,
        }))?;
        Ok(())
    }

    /// The next command, or `None` once the front-end dropped its sender.
    async fn next_command(&mut self) -> Option<Command> {
        let command = self.inbox.as_mut()?.recv().await;
        if command.is_none() {
            self.inbox = None;
        }
        command
    }

    /// Handles every command already waiting; `turn` is the running turn's
    /// token, if one runs.
    pub(super) fn drain_inbox(
        &mut self,
        turn: Option<&CancellationToken>,
    ) -> Result<(), SessionError> {
        while let Some(inbox) = self.inbox.as_mut() {
            let command = match inbox.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    self.inbox = None;
                    None
                }
            };
            self.handle(command, turn)?;
        }
        Ok(())
    }

    /// Acts on one command, `None` meaning the front-end dropped its sender,
    /// which is a quit nobody can confirm. While a turn runs, input is
    /// queued, and a cancel or a quit ends the turn through its token.
    pub(super) fn handle(
        &mut self,
        command: Option<Command>,
        turn: Option<&CancellationToken>,
    ) -> Result<(), SessionError> {
        match command {
            Some(Command::Submit(submission)) => {
                let state = match turn {
                    Some(_) => InputState::Queued,
                    None => InputState::Immediate,
                };
                self.accept(submission, state)
            }
            Some(Command::Cancel) => {
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Some(Command::Quit) | None => {
                self.quitting = true;
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Some(Command::Answer { .. }) => self.not_available("approvals are"),
            Some(Command::SetModel(_)) => self.not_available("switching the model is"),
            Some(Command::SetMode(_)) => self.not_available("switching the permission mode is"),
            Some(Command::Compact) => self.not_available("compaction is"),
        }
    }

    /// Records a submission, or tells the user why it was not; input too
    /// large for its record is refused with nothing of it written.
    fn accept(&mut self, submission: Submission, state: InputState) -> Result<(), SessionError> {
        if !submission.attachments.is_empty() || !submission.images.is_empty() {
            return self.refuse(
                "input",
                "attachments and images are not available in this build",
            );
        }
        match self.record_input(submission.text, submission.source, state) {
            Ok(_) => Ok(()),
            Err(error @ SessionError::InputTooLarge { .. }) => {
                self.refuse("input", &error.to_string())
            }
            Err(error) => Err(error),
        }
    }

    fn not_available(&mut self, what: &str) -> Result<(), SessionError> {
        self.refuse(
            "unsupported",
            &format!("{what} not available in this build"),
        )
    }

    /// Tells the user, through an `error` record, why a command did nothing.
    fn refuse(&mut self, class: &str, message: &str) -> Result<(), SessionError> {
        self.append(RecordBody::Error(EngineError {
            class: class.to_owned(),
            message: message.to_owned(),
            op: None,
        }))?;
        Ok(())
    }
}
