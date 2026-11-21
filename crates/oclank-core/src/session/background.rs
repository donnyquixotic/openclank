//! Background agents. An agent without `edit` or `write` runs in a session
//! of its own beside this one, which goes on taking input and running
//! turns. It starts with the mode and rules in force then, and later
//! switches here don't reach it; a lasting answer given in any thread holds
//! for every thread from its next step. Its turn is polled whenever this
//! session waits, and its report is recorded at the next safe point: the
//! start of a step, or between turns, where a finished agent's report
//! starts a turn.

use std::mem;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::commands::{DRAIN_LIMIT, Refusal};
use super::{Session, SessionError};
use crate::frontend::Command;
use crate::permissions::Rule;
use crate::record::{
    AgentEnding, AgentReport, PermissionMode, RecordBody, SessionId, TurnEnd, TurnFinished,
};
use crate::workspace::worktree::Worktree;

/// The most background agents that run at once.
pub(super) const MAX_RUNNING: usize = 6;

/// A background agent's turn, polled by its parent.
pub(super) type Run = Pin<Box<dyn Future<Output = Ended> + Send>>;

/// A background agent while it runs.
pub(super) struct Running {
    pub(super) child: SessionId,
    pub(super) stop: CancellationToken,
    /// Where its approval answers go.
    pub(super) answers: mpsc::Sender<Command>,
    pub(super) run: Run,
}

impl Running {
    /// The agent's session.
    pub(super) const fn child(&self) -> SessionId {
        self.child
    }
}

/// A background agent whose turn ended, waiting to be reported.
pub(super) struct Ended {
    pub(super) child: Box<Session>,
    pub(super) label: String,
    pub(super) finished: Result<TurnFinished, SessionError>,
    pub(super) stopped: bool,
    /// A writer's checkout, which a teammate shares.
    pub(super) checkout: Option<Worktree>,
    /// For a teammate, the ids of its unfinished tasks, pending again.
    pub(super) returned: Option<Vec<u32>>,
}

/// A lasting answer given in one thread of a session, which every thread
/// takes once.
pub(super) enum Lasting {
    /// Yes for the session to an edit: ask mode becomes auto-edit.
    Edits,
    /// Reads beneath this directory outside the workspace.
    Read(PathBuf),
    /// Rules "always" saved.
    Rules(Vec<Rule>),
    /// A host "always" saved, with the file it was saved to.
    Host(String, PathBuf),
}

/// The lasting answers of a session and its background agents, in the
/// order given.
pub(super) type SharedLasting = Arc<Mutex<Vec<Lasting>>>;

impl Session {
    /// Runs `child`'s turn in the background as `label`, in `checkout` for
    /// a writer, until it ends or is stopped.
    pub(super) fn run_in_background(
        &mut self,
        mut child: Self,
        label: String,
        checkout: Option<Worktree>,
    ) {
        let stop = CancellationToken::new();
        let (answers, inbox) = mpsc::channel(DRAIN_LIMIT);
        // Without a front-end, the agent has none either.
        child.inbox = self.inbox.is_some().then_some(inbox);
        let id = child.writer.session();
        let turn = stop.clone();
        let run = Box::pin(async move {
            let finished = child.run_turn(&turn).await;
            // The agent's commands end with its run.
            let ended = child.end_commands().await;
            let finished = finished.and_then(|finished| ended.map(|()| finished));
            Ended {
                child: Box::new(child),
                label,
                finished,
                stopped: turn.is_cancelled(),
                checkout,
                returned: None,
            }
        });
        self.background.push(Running {
            child: id,
            stop,
            answers,
            run,
        });
    }

    /// How many background agents run now.
    pub(super) const fn running(&self) -> usize {
        self.background.len()
    }

    /// Polls the background agents and commands, keeping each that ended
    /// for its record; whether any waits, or the team has news for its
    /// lead.
    pub(super) fn poll_background(&mut self, cx: &mut Context<'_>) -> bool {
        self.poll_commands(cx);
        let mut at = 0;
        while let Some(running) = self.background.get_mut(at) {
            if let Poll::Ready(ended) = running.run.as_mut().poll(cx) {
                self.background.remove(at);
                self.ended.push(ended);
            } else {
                at += 1;
            }
        }
        !self.ended.is_empty() || !self.commands_ended.is_empty() || self.team_news()
    }

    /// Records the report of each background agent that ended, in the order
    /// they ended, then what its team sent this session, then the end of
    /// each background command that did.
    pub(super) fn report_ended(&mut self) -> Result<(), SessionError> {
        for ended in mem::take(&mut self.ended) {
            let (ending, text) = match ended.finished {
                Ok(finished) => {
                    let (ending, text) =
                        report(&ended.child, finished, ended.stopped, self.quitting);
                    match (ending, &ended.returned) {
                        (AgentEnding::Stopped, Some(_)) => (ending, TEAMMATE_STOPPED.to_owned()),
                        _ => (ending, text),
                    }
                }
                Err(error) => (
                    AgentEnding::Failed,
                    format!("The agent failed: {error}. Any changes it made remain."),
                ),
            };
            // A team's checkout stays while the team does.
            let (files, left) = ended
                .checkout
                .as_ref()
                .map(|checkout| changes(checkout, ended.returned.is_none()))
                .unwrap_or_default();
            let returned = match ended.returned.as_deref() {
                None | Some([]) => String::new(),
                Some(ids) => {
                    let ids: Vec<String> = ids.iter().map(u32::to_string).collect();
                    format!(
                        "\n\nIts unfinished tasks are pending again: {}.",
                        ids.join(", ")
                    )
                }
            };
            let text = self.bounded(&format!("{text}{left}{returned}"));
            self.append(RecordBody::AgentReport(AgentReport {
                child: ended.child.writer.session(),
                label: ended.label,
                ending,
                text,
                files,
            }))?;
        }
        self.receive_messages()?;
        self.record_command_ends()
    }

    /// Passes an approval answer to the background agent `child`.
    pub(super) fn answer_agent(
        &mut self,
        child: SessionId,
        command: Command,
    ) -> Result<(), SessionError> {
        let sent = self
            .background
            .iter()
            .find(|running| running.child == child)
            .is_some_and(|running| running.answers.try_send(command).is_ok());
        if sent {
            Ok(())
        } else {
            self.refuse(Refusal::Answer, "the agent can't take that answer now")
        }
    }

    /// Stops the background agent `child`, or every one for `None`.
    pub(super) fn stop_agents(&self, child: Option<SessionId>) {
        self.background
            .iter()
            .filter(|running| child.is_none_or(|child| running.child == child))
            .for_each(|running| running.stop.cancel());
    }

    /// Stops every background agent and command and waits for each to end,
    /// for a quit or `exec`'s end.
    pub(super) async fn stop_background(&mut self) -> Result<(), SessionError> {
        self.stop_agents(None);
        self.stop_commands(None).await;
        std::future::poll_fn(|cx| {
            self.poll_background(cx);
            if self.background.is_empty() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        self.report_ended()
    }

    /// Records `answer` for every thread, and takes it here.
    pub(super) fn last(&mut self, answer: Lasting) -> Result<(), SessionError> {
        self.lasting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(answer);
        self.take_lasting()
    }

    /// Takes the lasting answers given since this thread last took them,
    /// each once: a rule removed from its file and reloaded stays removed.
    pub(super) fn take_lasting(&mut self) -> Result<(), SessionError> {
        let lasting = Arc::clone(&self.lasting);
        // Answers are pushed whole, so a panicking holder left them valid.
        let lasting = lasting.lock().unwrap_or_else(PoisonError::into_inner);
        for answer in lasting.iter().skip(self.lasting_taken) {
            match answer {
                Lasting::Edits if self.mode() == PermissionMode::Ask => {
                    self.change_mode(PermissionMode::AutoEdit)?;
                }
                Lasting::Edits => {}
                Lasting::Read(directory) => {
                    if !self.outside_reads.contains(directory) {
                        self.outside_reads.push(directory.clone());
                    }
                }
                Lasting::Rules(rules) => Arc::make_mut(&mut self.rules).extend(rules.clone()),
                Lasting::Host(host, source) => {
                    Arc::make_mut(&mut self.rules).allow_fetch(host.clone(), source);
                }
            }
        }
        self.lasting_taken = lasting.len();
        Ok(())
    }
}

/// What the model is told of a teammate that was stopped, at work or idle.
const TEAMMATE_STOPPED: &str =
    "The teammate was stopped. Any changes it made remain in the team's checkout.";

/// What the model is told of a background agent the session ended during.
pub(super) const INTERRUPTED: &str = "The session ended while this agent ran, so it didn't finish and wasn't restarted. Any changes it made remain.";

/// How a background agent whose turn `finished` ended, and what the model
/// is told; one stopped by a quit was interrupted.
fn report(
    child: &Session,
    finished: TurnFinished,
    stopped: bool,
    quitting: bool,
) -> (AgentEnding, String) {
    let ending = match finished.reason {
        TurnEnd::Completed => AgentEnding::Finished,
        TurnEnd::Cancelled if stopped && quitting => AgentEnding::Interrupted,
        TurnEnd::Cancelled if stopped => AgentEnding::Stopped,
        TurnEnd::Cancelled | TurnEnd::MaxSteps | TurnEnd::Error | TurnEnd::Interrupted => {
            AgentEnding::Failed
        }
    };
    let text = match ending {
        AgentEnding::Stopped => {
            "The user stopped the agent before it finished. Any changes it made remain.".to_owned()
        }
        AgentEnding::Interrupted => INTERRUPTED.to_owned(),
        AgentEnding::Finished | AgentEnding::Failed => super::delegate::ending(child, finished).1,
    };
    (ending, text)
}

/// What a writer's `checkout` changed, and what the model is told of it.
/// One that changed nothing is removed at once where it may be, `removing`.
pub(super) fn changes(checkout: &Worktree, removing: bool) -> (Vec<String>, String) {
    match checkout.changed() {
        Ok(files) if files.is_empty() && removing => {
            let removed = match checkout.remove() {
                Ok(()) => "so its checkout was removed".to_owned(),
                Err(error) => format!("and its checkout couldn't be removed: {error}"),
            };
            (files, format!("\n\nIt changed no files, {removed}."))
        }
        Ok(files) if files.is_empty() => (
            files,
            format!(
                "\n\nIts checkout at {} on branch {} holds no change.",
                checkout.path.display(),
                checkout.branch
            ),
        ),
        Ok(files) => {
            let text = format!(
                "\n\nIts changes are in its checkout at {} on branch {}, not in the user's folder yet: {}.",
                checkout.path.display(),
                checkout.branch,
                files.join(", ")
            );
            (files, text)
        }
        Err(error) => (
            Vec::new(),
            format!(
                "\n\nWhat it changed in its checkout at {} couldn't be listed: {error}.",
                checkout.path.display()
            ),
        ),
    }
}
