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
use crate::record::{AgentEnding, AgentReport, RecordBody, SessionId, TurnEnd, TurnFinished};

/// The most background agents that run at once.
pub(super) const MAX_RUNNING: usize = 6;

/// A background agent's turn, polled by its parent.
type Run = Pin<Box<dyn Future<Output = Ended> + Send>>;

/// A background agent while it runs.
pub(super) struct Running {
    child: SessionId,
    stop: CancellationToken,
    /// Where its approval answers go.
    answers: mpsc::Sender<Command>,
    run: Run,
}

/// A background agent whose turn ended, waiting to be reported.
pub(super) struct Ended {
    child: Box<Session>,
    label: String,
    finished: Result<TurnFinished, SessionError>,
    stopped: bool,
}

/// The lasting answers given in any thread of a session: directories read
/// outside the workspace, and the rules and hosts "always" saved.
#[derive(Default)]
pub(super) struct Lasting {
    reads: Vec<PathBuf>,
    rules: Vec<Rule>,
    hosts: Vec<(String, PathBuf)>,
}

/// Shared by a session and its background agents.
pub(super) type SharedLasting = Arc<Mutex<Lasting>>;

impl Session {
    /// Runs `child`'s turn in the background as `label`, until it ends or
    /// is stopped.
    pub(super) fn run_in_background(&mut self, mut child: Self, label: String) {
        let stop = CancellationToken::new();
        let (answers, inbox) = mpsc::channel(DRAIN_LIMIT);
        // Without a front-end, the agent has none either.
        child.inbox = self.inbox.is_some().then_some(inbox);
        let id = child.writer.session();
        let turn = stop.clone();
        let run = Box::pin(async move {
            let finished = child.run_turn(&turn).await;
            Ended {
                child: Box::new(child),
                label,
                finished,
                stopped: turn.is_cancelled(),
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

    /// Polls the background agents, keeping each that ended for its
    /// report; whether any report waits.
    pub(super) fn poll_background(&mut self, cx: &mut Context<'_>) -> bool {
        let mut at = 0;
        while let Some(running) = self.background.get_mut(at) {
            if let Poll::Ready(ended) = running.run.as_mut().poll(cx) {
                self.background.remove(at);
                self.ended.push(ended);
            } else {
                at += 1;
            }
        }
        !self.ended.is_empty()
    }

    /// Records the report of each background agent that ended, in the order
    /// they ended.
    pub(super) fn report_ended(&mut self) -> Result<(), SessionError> {
        for ended in mem::take(&mut self.ended) {
            let (ending, text) = match ended.finished {
                Ok(finished) => report(&ended.child, finished, ended.stopped),
                Err(error) => (
                    AgentEnding::Failed,
                    format!("The agent failed: {error}. Any changes it made remain."),
                ),
            };
            let text = self.bounded(&text);
            self.append(RecordBody::AgentReport(AgentReport {
                child: ended.child.writer.session(),
                label: ended.label,
                ending,
                text,
            }))?;
        }
        Ok(())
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

    /// Stops every background agent and waits for each to end, for a quit.
    pub(super) async fn stop_background(&mut self) -> Result<(), SessionError> {
        self.stop_agents(None);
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

    /// Records a lasting read answer for every thread, and takes it here.
    pub(super) fn last_read(&mut self, directory: PathBuf) {
        self.lasting_mut().reads.push(directory);
        self.take_lasting();
    }

    /// Records rules "always" saved for every thread, and takes them here.
    pub(super) fn last_rules(&mut self, rules: Vec<Rule>) {
        self.lasting_mut().rules.extend(rules);
        self.take_lasting();
    }

    /// Records a host "always" saved for every thread, and takes it here.
    pub(super) fn last_host(&mut self, host: String, source: PathBuf) {
        self.lasting_mut().hosts.push((host, source));
        self.take_lasting();
    }

    /// Takes the lasting answers any thread gave that this one lacks.
    pub(super) fn take_lasting(&mut self) {
        let lasting = Arc::clone(&self.lasting);
        let lasting = lasting.lock().unwrap_or_else(PoisonError::into_inner);
        for directory in &lasting.reads {
            if !self.outside_reads.contains(directory) {
                self.outside_reads.push(directory.clone());
            }
        }
        let rules: Vec<Rule> = lasting
            .rules
            .iter()
            .filter(|rule| !self.rules.rules().contains(rule))
            .cloned()
            .collect();
        let hosts: Vec<&(String, PathBuf)> = lasting
            .hosts
            .iter()
            .filter(|(host, _)| !self.rules.allows_fetch(host))
            .collect();
        if rules.is_empty() && hosts.is_empty() {
            return;
        }
        let own = Arc::make_mut(&mut self.rules);
        own.extend(rules);
        for (host, source) in hosts {
            own.allow_fetch(host.clone(), source);
        }
    }

    fn lasting_mut(&self) -> std::sync::MutexGuard<'_, Lasting> {
        // Lists pushed whole, so a panicking holder left them valid.
        self.lasting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How a background agent whose turn `finished` ended, and what the model
/// is told.
fn report(child: &Session, finished: TurnFinished, stopped: bool) -> (AgentEnding, String) {
    let ending = match finished.reason {
        TurnEnd::Completed => AgentEnding::Finished,
        TurnEnd::Cancelled if stopped => AgentEnding::Stopped,
        TurnEnd::Cancelled | TurnEnd::MaxSteps | TurnEnd::Error | TurnEnd::Interrupted => {
            AgentEnding::Failed
        }
    };
    let text = match ending {
        AgentEnding::Stopped => {
            "The user stopped the agent before it finished. Any changes it made remain.".to_owned()
        }
        _ => super::delegate::ending(child, finished).1,
    };
    (ending, text)
}
