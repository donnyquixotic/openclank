//! A teammate: an agent a named `delegate` call starts in the team's one
//! checkout, made from the last commit by the first. It runs in the
//! background as any agent there does, but its turn's end doesn't end it:
//! its final message goes to the lead, and it waits idle, costing nothing,
//! until a message wakes it for another turn, or it is stopped.

use std::future::poll_fn;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::background::{Ended, Running};
use super::commands::DRAIN_LIMIT;
use super::delegate::ending;
use super::team::{MemberState, Membership, Team};
use super::{Session, SessionError};
use crate::agents::Agent;
use crate::record::{
    Delegated, InputSource, JsonObject, Op, RecordBody, TeamMessage, ToolIntent, ToolStatus,
    TurnEnd, TurnFinished, Writer,
};
use crate::tools::{DelegateArgs, LEAD};

/// What a teammate is told beside its agent's prompt; `{name}` is its name.
const PROMPT: &str = include_str!("teammate.md");

impl Session {
    /// Starts `agent` on its model as the teammate `name` on `task`, for
    /// the call `op` with `args`, in the team's checkout of `repository`.
    pub(super) fn start_teammate(
        &mut self,
        (op, args): (Op, JsonObject),
        mut agent: Agent,
        (name, task): (String, String),
        repository: Option<PathBuf>,
    ) -> Result<(), SessionError> {
        let Some(repository) = repository else {
            return self.not_delegated(op, "A team needs a Git repository with a commit.");
        };
        let Some(membership) = self.team.clone() else {
            return self.not_delegated(op, "No team is on.");
        };
        let model = self.model_of(&agent)?;
        if Team::lock(&membership.team).has(&name) {
            let text = format!(
                "The team already has a member named {name}; give this teammate another name."
            );
            return self.not_delegated(op, &text);
        }
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: DelegateArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let writer = Writer::create(self.writer.sessions(), Arc::clone(&self.redactor))?;
        let shared = Team::lock(&membership.team).place.clone();
        let place = match shared {
            Some(place) => place,
            None => match self.checkout(&repository, "team", &writer) {
                Ok(Some(place)) => place,
                Ok(None) => {
                    return self.not_delegated(op, "A team needs a Git repository with a commit.");
                }
                Err(error) => {
                    let text = format!("The team can't get its checkout: {error}.");
                    return self.not_delegated(op, &text);
                }
            },
        };
        self.append_synced(RecordBody::Delegated(Delegated {
            op,
            child: writer.session(),
            agent: agent.name.clone(),
            label: Some(name.clone()),
            checkout: Some(place.record()),
            teammate: true,
        }))?;
        agent.prompt = format!("{}\n\n{}", agent.prompt, PROMPT.replace("{name}", &name));
        let own = place.for_new_session();
        let mut child = self.child(writer, &agent, model, op, true, Some(&own))?;
        child.team = Some(Membership {
            team: Arc::clone(&membership.team),
            name: name.clone(),
        });
        child.submit(task, InputSource::Delegate)?;
        let text = format!(
            "Started the teammate {name} in the team's checkout at {} on branch {}, from the last commit. Its messages, and a report each time it goes idle, come to you; go on meanwhile.",
            place.tree.path.display(),
            place.tree.branch
        );
        let tree = place.tree.clone();
        {
            let mut team = Team::lock(&membership.team);
            team.join(name.clone(), child.writer.session());
            team.place.get_or_insert(place);
        }
        self.run_teammate(child, name, tree);
        self.finish_call(op, ToolStatus::Ok, None, None, 0, &text)
    }

    /// Runs the teammate `child`, named `name`, in the background until it
    /// is stopped or a turn of its fails.
    fn run_teammate(
        &mut self,
        mut child: Self,
        name: String,
        checkout: crate::workspace::worktree::Worktree,
    ) {
        let stop = CancellationToken::new();
        let (answers, inbox) = mpsc::channel(DRAIN_LIMIT);
        // Without a front-end, the agent has none either.
        child.inbox = self.inbox.is_some().then_some(inbox);
        let id = child.writer.session();
        let turn = stop.clone();
        let run = Box::pin(async move {
            let finished = child.teammate_turns(&name, &turn).await;
            // The teammate's commands end with it.
            let ended = child.end_commands().await;
            let finished = finished.and_then(|finished| ended.map(|()| finished));
            let returned = child
                .team
                .as_ref()
                .map(|membership| Team::lock(&membership.team).leave(&name))
                .unwrap_or_default();
            Ended {
                child: Box::new(child),
                label: name,
                finished,
                stopped: turn.is_cancelled(),
                checkout: Some(checkout),
                returned: Some(returned),
            }
        });
        self.background.push(Running {
            child: id,
            stop,
            answers,
            run,
        });
    }

    /// Runs this teammate's turns: each one's end goes to the lead as an
    /// idle report, and a message starts the next. A stop while idle ends
    /// the last turn as cancelled.
    async fn teammate_turns(
        &mut self,
        name: &str,
        turn: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let Some(Membership { team, .. }) = self.team.clone() else {
            return self.run_turn(turn).await;
        };
        loop {
            let finished = self.run_turn(turn).await?;
            if turn.is_cancelled() {
                return Ok(finished);
            }
            let text = self.bounded(&ending(self, finished).1);
            {
                let mut team = Team::lock(&team);
                team.set_state(name, MemberState::Idle);
                team.send(
                    LEAD,
                    TeamMessage {
                        from: name.to_owned(),
                        to: LEAD.to_owned(),
                        idle: true,
                        text,
                    },
                );
            }
            if !self.wait_for_message(&team, name, turn).await? {
                return Ok(TurnFinished {
                    reason: TurnEnd::Cancelled,
                    ..finished
                });
            }
            Team::lock(&team).set_state(name, MemberState::Working);
        }
    }

    /// Waits idle until a message for `name` is recorded, `true`, or `turn`
    /// is cancelled, `false`.
    async fn wait_for_message(
        &mut self,
        team: &Arc<std::sync::Mutex<Team>>,
        name: &str,
        turn: &CancellationToken,
    ) -> Result<bool, SessionError> {
        loop {
            let bell = Team::lock(team)
                .members
                .iter()
                .find(|member| member.name == name && member.state != MemberState::Gone)
                .map(|member| Arc::clone(&member.wake));
            let Some(bell) = bell else {
                return Ok(false);
            };
            let mut notified = pin!(bell.notified());
            let mut cancelled = pin!(turn.cancelled());
            let woke = poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    Poll::Ready(false)
                } else {
                    notified.as_mut().poll(cx).map(|()| true)
                }
            })
            .await;
            // A message taken at the turn's last step leaves its wake
            // behind, which finds nothing new.
            if !woke || self.receive_messages()? > 0 {
                return Ok(woke);
            }
        }
    }
}
