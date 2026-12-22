//! The engine task: the commands a front-end sends, between turns and while
//! one runs. Input that arrives during a turn is recorded as queued at once
//! and delivered by the next turn, which starts as soon as the running one
//! ends, so a backlog drains turn by turn, oldest first.

use std::pin::pin;

use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::sync::CancellationToken;

use super::inbox::{Inbound, Woke};
use super::{Session, SessionError, error_message};
use crate::frontend::Command;
use crate::record::{EngineError, InputState, RecordBody, Shutdown, ShutdownReason, TurnEnd};

/// What ended a wait between turns.
enum Idle {
    Command(Inbound),
    /// A background agent ended; its report is recorded next.
    Ended,
    /// The quit token fired, or nothing more can come.
    Quit,
}

/// What a closed command channel means to a running session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The front-end went away: the running turn is cancelled and the
    /// session ends with `shutdown {quit}`.
    Interactive,
    /// Headless: the end of the input cancels nothing, the input waiting is
    /// still delivered, and the session ends with `shutdown {exec_done}`;
    /// only a quit cancels.
    Exec,
}

/// What a refusal is about, as the `error` record's class names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// A model switch.
    Model,
    /// An answer no open prompt takes.
    Answer,
    /// A permission mode that cannot be switched to.
    Mode,
    /// Rules "always" could not save.
    Rules,
    /// A skill that can no longer be used.
    Skill,
    /// A file an input named that could not be attached.
    Attachment,
    /// A compaction that did not happen.
    Compact,
    /// An undo that did not happen, or not all of it.
    Undo,
    /// A plan that could not be accepted.
    Plan,
    /// An agent that runs on the session's model instead of its own.
    Delegate,
    /// A goal that couldn't be set or cleared.
    Goal,
    /// A `Stop` hook that kept sending the model back.
    Hook,
    /// A reply with neither text nor a call.
    Reply,
    /// A request not sent past `exec`'s spending limit.
    Budget,
    /// A fork whose copy couldn't be written.
    Fork,
    /// A request that goes once more, on the fallback model.
    Fallback,
}

impl Refusal {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Answer => "answer",
            Self::Mode => crate::frontend::MODE_REFUSED,
            Self::Rules => crate::frontend::RULES_REFUSED,
            Self::Skill => "skill",
            Self::Attachment => "attachment",
            Self::Compact => "compact",
            Self::Undo => "undo",
            Self::Plan => "plan",
            Self::Delegate => "delegate",
            Self::Goal => "goal",
            Self::Hook => "hook",
            Self::Reply => "reply",
            Self::Budget => "budget",
            Self::Fork => "fork",
            Self::Fallback => crate::frontend::FALLBACK,
        }
    }
}

/// The most commands one drain handles: a full channel's worth.
pub(super) const DRAIN_LIMIT: usize = 64;

impl Session {
    /// Runs the session on `commands` until a quit, sent on the channel or
    /// signalled through `quit`, or until the channel closes as `ending`
    /// says, then writes `shutdown` and returns the last turn's result, or
    /// `None` when no turn ran. `quit` stays usable after the channel
    /// closes, so a headless run can still be stopped once its input has
    /// ended. Input still queued after a quit stays queued, for resume to
    /// give back to the input box.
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
        self.quit = Some(quit.clone());
        self.ending = ending;
        // What was sent before the session ran, such as `exec`'s prompt,
        // joins the input waiting from before, so the first turn has it.
        self.drain_inbox(None)?;
        let mut last = None;
        loop {
            self.report_ended()?;
            // Compacting first lets a `!command` typed during the summary
            // run before the next turn or wait.
            self.compact_if_asked(&quit).await?;
            self.accept_plan_if_asked()?;
            self.run_user_commands(&quit).await?;
            while !self.quitting && self.turn_waiting()? {
                let end = self.run_turn(&quit.child_token()).await?.reason;
                last = Some(end);
                self.quitting |= quit.is_cancelled();
                self.drain_inbox(None)?;
                // A report that came in starts the turn the goal waits for.
                self.report_ended()?;
                if !self.quitting {
                    self.pursue_goal(end, &quit.child_token()).await?;
                }
                self.report_ended()?;
                self.compact_if_asked(&quit).await?;
                self.accept_plan_if_asked()?;
                self.run_user_commands(&quit).await?;
            }
            // With no input to come, a paused goal or the spending limit ends
            // the run: its agents are stopped, as at any end.
            if self.quitting
                || (self.inbox.is_none()
                    && (self.background.is_empty() || self.goal_paused() || self.limit_reached()))
            {
                break;
            }
            if self.turn_waiting()? {
                continue;
            }
            match self.next_command(&quit).await {
                Idle::Command(command) => self.handle(command, None)?,
                Idle::Ended => {}
                Idle::Quit => {
                    self.quitting |= quit.is_cancelled() || self.ending == Ending::Interactive;
                }
            }
            self.drain_inbox(None)?;
        }
        self.stop_at_limit(&mut last)?;
        self.stop_background().await?;
        let reason = if self.quitting {
            ShutdownReason::Quit
        } else {
            ShutdownReason::ExecDone
        };
        self.append(RecordBody::Shutdown(Shutdown { reason }))?;
        Ok(last)
    }

    /// Whether a message, or a report that starts a turn, is waiting for
    /// one; a `!command` that ran waits for the next message instead of
    /// starting one.
    pub(super) fn ready(&self) -> Result<bool, SessionError> {
        let conversation = self.fold()?;
        Ok(conversation.message_waiting || conversation.report_waiting)
    }

    /// Whether a turn starts now: for a message, or for a report unless a
    /// paused goal holds it for your next message.
    fn turn_waiting(&self) -> Result<bool, SessionError> {
        let conversation = self.fold()?;
        Ok(conversation.message_waiting || (conversation.report_waiting && !self.goal_paused()))
    }

    /// The next command or the end of the channel, or a background agent
    /// that ended, waiting on whichever of them can still come.
    async fn next_command(&mut self, quit: &CancellationToken) -> Idle {
        if !self.ended.is_empty() || !self.commands_ended.is_empty() {
            return Idle::Ended;
        }
        if self.inbox.is_none() && self.background.is_empty() {
            return Idle::Quit;
        }
        let cancelled = pin!(quit.cancelled());
        match self.idle(cancelled).await {
            Woke::Cancelled => Idle::Quit,
            Woke::Inbound(inbound) => Idle::Command(inbound),
            Woke::Other(()) => Idle::Ended,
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
        let command = match inbound {
            Inbound::Command(command) => command,
            Inbound::Closed if self.ending == Ending::Exec => return Ok(()),
            Inbound::Closed => Command::Quit,
        };
        match command {
            Command::Submit(submission) => {
                let state = if turn.is_some() {
                    InputState::Queued
                } else {
                    InputState::Immediate
                };
                self.record_input(submission.text, submission.source, state)?;
                self.heard_you();
                Ok(())
            }
            Command::SetGoal(condition) => self.set_goal(condition, turn.is_some()),
            Command::ClearGoal => self.clear_goal(),
            Command::Cancel => {
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Command::Fork { at } => self.fork(at),
            Command::Quit => {
                self.quitting = true;
                if let Some(turn) = turn {
                    turn.cancel();
                }
                Ok(())
            }
            Command::Answer {
                session: Some(child),
                ..
            }
            | Command::AnswerAlways {
                session: Some(child),
                ..
            }
            | Command::StopCommand {
                session: Some(child),
                ..
            } if child != self.writer.session() => self.answer_agent(child, command),
            Command::Answer { op, answer, .. } => self.answer_prompt(op, answer),
            Command::AnswerAlways { op, rules, .. } => self.answer_always(op, &rules),
            Command::StopAgent(child) => {
                self.stop_agents(Some(child));
                Ok(())
            }
            Command::StopAgents => {
                self.stop_agents(None);
                Ok(())
            }
            Command::StopCommand { op, .. } => {
                self.stop_command_now(op);
                Ok(())
            }
            Command::SetModel(binding) => self.set_model(binding),
            Command::SetEffort(effort) => self.set_effort(effort),
            Command::SetRole { role, model } => {
                self.open_role(role, model.as_ref(), "this session keeps what it had")
            }
            Command::SetMode(mode) => {
                self.planned_from = None;
                self.set_mode(mode)
            }
            Command::AutoWithoutSandbox => {
                self.planned_from = None;
                self.set_auto_without_sandbox()
            }
            Command::SetNetwork(network) => {
                if let Some(shell) = &self.shell {
                    shell.set_network(network);
                }
                Ok(())
            }
            Command::ShowPermissions => {
                self.show_permissions();
                Ok(())
            }
            Command::SetAutonomy { switch, on } => self.set_autonomy(switch, on),
            Command::AddAllowRule(text) => self.change_allow_rule(&text, true),
            Command::RemoveAllowRule(text) => self.change_allow_rule(&text, false),
            Command::Compact(focus) => {
                self.compact_asked = Some(focus);
                Ok(())
            }
            Command::Undo { confirmed } => self.undo(confirmed, turn.is_some()),
            Command::Plan(text) => self.plan(text, turn.is_some()),
            Command::AcceptPlan { clear } => {
                self.plan_accepted = Some(clear);
                Ok(())
            }
            Command::TakeBack => self.take_back(turn.is_some()),
            command @ (Command::ReadChanges { .. } | Command::StopReading) => {
                self.reading_asked(command);
                Ok(())
            }
        }
    }

    /// Tells the user, through an `error` record, why a command did nothing,
    /// in a message bounded as every error record's is.
    pub(super) fn refuse(&mut self, class: Refusal, message: &str) -> Result<(), SessionError> {
        let message = error_message(&self.redactor, message);
        self.append(RecordBody::Error(EngineError {
            class: class.as_str().to_owned(),
            message,
        }))?;
        Ok(())
    }
}
