//! The engine task: the commands a front-end sends, between turns and while
//! one runs. Input that arrives during a turn is recorded as queued at once
//! and delivered by the next turn, which starts as soon as the running one
//! ends, so a backlog drains turn by turn, oldest first.

use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::sync::CancellationToken;

use super::{MAX_ERROR_BYTES, Session, SessionError};
use crate::frontend::{Command, Submission};
use crate::provider::{bounded, screened_cut};
use crate::record::{EngineError, InputState, RecordBody, Shutdown, ShutdownReason, TurnEnd};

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

/// The most commands one drain handles: a full channel's worth.
const DRAIN_LIMIT: usize = 64;

impl Session {
    /// Runs the session on `commands` until a quit, sent on the channel or
    /// signalled through `quit`, or until the channel closes as `ending`
    /// says, then writes `shutdown`, and returns how the last turn ended, if
    /// one ran. `quit` stays usable after the channel closes, so a headless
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
    ) -> Result<Option<TurnEnd>, SessionError> {
        self.inbox = Some(commands);
        self.ending = ending;
        let mut last = None;
        loop {
            while !self.quitting && !self.fold()?.queued_inputs.is_empty() {
                last = Some(self.run_turn(&quit.child_token()).await?.reason);
                self.quitting |= quit.is_cancelled();
                self.drain_inbox(None)?;
            }
            if self.quitting || self.inbox.is_none() {
                break;
            }
            match self.next_command(&quit).await {
                Some(command) => self.handle(command, None)?,
                None => self.quitting = true,
            }
            self.drain_inbox(None)?;
        }
        let reason = if self.quitting {
            ShutdownReason::Quit
        } else {
            ShutdownReason::ExecDone
        };
        self.append(RecordBody::Shutdown(Shutdown { reason }))?;
        Ok(last)
    }

    /// The next command, `Some(None)` once the front-end dropped its
    /// sender, or `None` when `quit` fires first.
    async fn next_command(&mut self, quit: &CancellationToken) -> Option<Option<Command>> {
        let inbox = self.inbox.as_mut()?;
        let mut quitting = pin!(quit.cancelled());
        let command = poll_fn(|cx| {
            if quitting.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            inbox.poll_recv(cx).map(Some)
        })
        .await?;
        if command.is_none() {
            self.inbox = None;
        }
        Some(command)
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

    /// Acts on one command, `None` meaning the channel closed, which is a
    /// quit or the end of the input as the session's [`Ending`] says. While
    /// a turn runs, input is queued, and a cancel or a quit ends the turn
    /// through its token.
    pub(super) fn handle(
        &mut self,
        command: Option<Command>,
        turn: Option<&CancellationToken>,
    ) -> Result<(), SessionError> {
        match command {
            Some(Command::Submit(submission)) => {
                let headless_later = self.ending == Ending::Exec && self.received_input;
                let state = if turn.is_some() || headless_later {
                    InputState::Queued
                } else {
                    InputState::Immediate
                };
                self.accept(submission, state)
            }
            Some(Command::Cancel) => {
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            None if self.ending == Ending::Exec => Ok(()),
            Some(Command::Quit) | None => {
                self.quitting = true;
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Some(Command::Answer { .. }) => self.not_available("approvals are"),
            Some(Command::SetModel(binding)) => self.set_model(binding),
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
            Ok(_) => {
                self.received_input = true;
                Ok(())
            }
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
    /// The message is cut to [`MAX_ERROR_BYTES`], since an `error` record
    /// cannot spill, and withheld when the cut leaves a credential's shape.
    pub(super) fn refuse(&mut self, class: &str, message: &str) -> Result<(), SessionError> {
        let message = screened_cut(&self.redactor, message, bounded(message, MAX_ERROR_BYTES));
        self.append(RecordBody::Error(EngineError {
            class: class.to_owned(),
            message,
            op: None,
        }))?;
        Ok(())
    }
}
