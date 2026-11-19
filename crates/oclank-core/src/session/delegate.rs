//! Delegation: a `delegate` call runs an agent in a session of its own, with
//! the agent's prompt, tools and model, under this session's mode, rules and
//! session answers as they stand, and the call's result is the agent's
//! final message. The agent sees nothing of this conversation. Its records
//! and events carry its own session id; while it runs, this session serves
//! the front-end, passing approval answers and mode switches on to it and
//! queuing input for the next turn here, and an answer that allows
//! something for the rest of the session holds here afterwards too.

use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::commands::{DRAIN_LIMIT, Refusal};
use super::compact::text_of;
use super::inbox::{Inbound, Woke};
use super::model::Active;
use super::{Session, SessionError, Setup};
use crate::agents::{Agent, Agents};
use crate::frontend::Command;
use crate::provider::{ModelRef, SystemBlock};
use crate::record::{
    ChildOf, Delegated, ErrorClass, ErrorInfo, InputSource, JsonObject, Op, PermissionMode,
    RecordBody, ToolIntent, ToolStatus, TurnEnd, TurnFinished, Writer,
};
use crate::tools::{DelegateArgs, OutputCollector};

/// What the call returns when the agent's last reply holds no text.
const NO_MESSAGE: &str = "The agent finished without a final message.";

/// What the call returns when the turn was stopped while the agent ran.
const STOPPED: &str = "The agent was stopped with the turn. Any changes it made remain.";

impl Session {
    /// Runs the agent `call` names on its task and answers `op` with what
    /// it ends with; an agent that can't be run fails the call, saying why.
    pub(super) async fn delegate(
        &mut self,
        op: Op,
        args: JsonObject,
        call: DelegateArgs,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let agent = match self
            .agents
            .current(&call.agent, self.rules.exclusions(), &self.redactor)
        {
            None => {
                let text = format!(
                    "No agent is named \"{}\"; the agents are {}.",
                    call.agent,
                    self.agents.names()
                );
                return self.not_delegated(op, &text);
            }
            Some(Err(problem)) => {
                let text = format!("The agent {} can't be used: {problem}.", call.agent);
                return self.not_delegated(op, &text);
            }
            Some(Ok(agent)) if agent.tools.as_ref().is_some_and(Vec::is_empty) => {
                let text = format!(
                    "The agent {} can't be used: none of the tools its file names exist.",
                    agent.name
                );
                return self.not_delegated(op, &text);
            }
            Some(Ok(agent)) => agent,
        };
        let model = self.model_of(&agent)?;
        let started = Instant::now();
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: DelegateArgs::NAME.to_owned(),
            args,
        }))?;
        let writer = Writer::create(self.writer.sessions(), Arc::clone(&self.redactor))?;
        self.append_synced(RecordBody::Delegated(Delegated {
            op,
            child: writer.session(),
            agent: agent.name.clone(),
        }))?;
        let mut child = self.child(writer, &agent, model, op)?;
        child.submit(call.task, InputSource::Delegate)?;
        let mode = child.mode;
        let finished = self.run_child(&mut child, cancel).await?;
        self.take_answers(&child, mode)?;
        let (status, text) = ending(&child, finished);
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let shown = {
            let mut output = OutputCollector::new(&self.redactor);
            output.push(text.as_bytes());
            output.finish().shown
        };
        self.finish_call(op, status, None, None, duration_ms, &shown)
    }

    /// Fails the call `op` before the agent starts, telling the model why.
    fn not_delegated(&mut self, op: Op, text: &str) -> Result<(), SessionError> {
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: text.to_owned(),
        };
        self.finish_call(op, ToolStatus::Error, None, Some(error), 0, text)
    }

    /// The model `agent` runs on: its file's, or the session's when it names
    /// none or the one it names can't be used, which a notice then says.
    fn model_of(&mut self, agent: &Agent) -> Result<Active, SessionError> {
        let session = self.active.clone();
        let Some(named) = &agent.model else {
            return Ok(session);
        };
        let opened = named
            .parse::<ModelRef>()
            .map_err(|error| error.to_string())
            .and_then(|model| {
                let opened = self
                    .models
                    .open(&model)
                    .map_err(|error| error.to_string())?;
                if *opened.provider.endpoint() == model.endpoint {
                    Ok(Active {
                        model,
                        effort: None,
                        provider: opened.provider,
                        prices: opened.prices,
                    })
                } else {
                    Err("its endpoint is served by another adapter".to_owned())
                }
            });
        match opened {
            Ok(active) => Ok(active),
            Err(why) => {
                let text = format!(
                    "The agent {}'s model {named} can't be used ({why}), so it runs on the session's model, {}.",
                    agent.name, session.model
                );
                self.refuse(Refusal::Delegate, &text)?;
                Ok(session)
            }
        }
    }

    /// The agent's session on `writer`, started by the call `op`, with the
    /// session's mode, rules and session answers as they stand.
    fn child(
        &self,
        writer: Writer,
        agent: &Agent,
        model: Active,
        op: Op,
    ) -> Result<Self, SessionError> {
        let setup = Setup {
            workspace: self.workspace.clone(),
            mode: self.mode,
            rules: (*self.rules).clone(),
            rule_files: self.rule_files.clone(),
            model: model.binding(),
            provider: model.provider,
            prices: model.prices,
            models: Arc::clone(&self.models),
            system: vec![SystemBlock {
                text: agent.prompt.clone(),
                cache_boundary: true,
            }],
            limits: self.limits,
            max_steps: self.max_steps,
            files: self
                .files
                .as_ref()
                .map(|files| Arc::new(files.for_new_session())),
            shell: self.shell.clone(),
            fetcher: self.fetcher.clone(),
            skills: self.skills.clone(),
            agents: Agents::default(),
            pause: Arc::clone(&self.pause),
        };
        let mut child = Self::new(writer, Vec::new(), setup, Arc::clone(&self.events))?;
        child.agent_tools.clone_from(&agent.tools);
        child.outside_reads.clone_from(&self.outside_reads);
        child.ending = self.ending;
        child.quit.clone_from(&self.quit);
        child.parent = Some(ChildOf {
            parent: self.writer.session(),
            op,
        });
        child.begin()?;
        Ok(child)
    }

    /// Runs `child`'s turn under `cancel` while serving the front-end:
    /// approval answers go to the agent, a mode switch goes to it as well,
    /// and everything else is handled here, as during any call.
    async fn run_child(
        &mut self,
        child: &mut Self,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let (forward, inbox) = mpsc::channel(DRAIN_LIMIT);
        // Without a front-end, the agent has none either.
        child.inbox = self.inbox.is_some().then_some(inbox);
        let mut forward = Some(forward);
        // Boxed, since a turn may run this delegation's turn in turn.
        let mut running = Box::pin(child.run_turn(cancel));
        loop {
            let inbound = match self.inbound_or(|cx| running.as_mut().poll(cx)).await {
                Woke::Other(finished) => return finished,
                Woke::Inbound(inbound) => inbound,
                Woke::Cancelled => continue,
            };
            // The agent takes each command as it comes, so a full channel
            // means answers no prompt is waiting for.
            let sent = |command: &Command| {
                forward
                    .as_ref()
                    .is_some_and(|forward| forward.try_send(command.clone()).is_ok())
            };
            match inbound {
                Inbound::Command(
                    command @ (Command::Answer { .. } | Command::AnswerAlways { .. }),
                ) => {
                    if !sent(&command) {
                        self.refuse(Refusal::Answer, "the agent can't take that answer now")?;
                    }
                }
                Inbound::Command(Command::SetMode(mode)) => {
                    sent(&Command::SetMode(mode));
                    self.handle(Inbound::Command(Command::SetMode(mode)), Some(cancel))?;
                }
                Inbound::Closed => {
                    forward = None;
                    self.handle(Inbound::Closed, Some(cancel))?;
                }
                inbound @ Inbound::Command(_) => self.handle(inbound, Some(cancel))?,
            }
        }
    }

    /// Keeps what the agent's approvals allowed for the rest of the session:
    /// the directories read outside the workspace, the rules "always"
    /// saved, and a switch to auto-edit an answer made after the mode it
    /// started in, `mode`, and after any switch you made meanwhile, which
    /// the agent took too.
    fn take_answers(&mut self, child: &Self, mode: PermissionMode) -> Result<(), SessionError> {
        for directory in &child.outside_reads {
            if !self.outside_reads.contains(directory) {
                self.outside_reads.push(directory.clone());
            }
        }
        self.rules = Arc::clone(&child.rules);
        if child.mode == mode || child.mode == self.mode {
            return Ok(());
        }
        self.change_mode(child.mode)
    }
}

/// How the call ends for an agent whose turn `finished`, and what the model
/// is told.
fn ending(child: &Session, finished: TurnFinished) -> (ToolStatus, String) {
    match finished.reason {
        TurnEnd::Completed => {
            let text = final_message(child);
            (
                ToolStatus::Ok,
                text.unwrap_or_else(|| NO_MESSAGE.to_owned()),
            )
        }
        TurnEnd::Cancelled => (ToolStatus::Cancelled, STOPPED.to_owned()),
        TurnEnd::MaxSteps => (
            ToolStatus::Error,
            format!(
                "The agent stopped at its limit of {} model requests before it finished. Any changes it made remain.",
                finished.steps
            ),
        ),
        TurnEnd::Error | TurnEnd::Interrupted => (
            ToolStatus::Error,
            format!(
                "The agent failed: {}. Any changes it made remain.",
                failure(child).map_or("its turn ended in an error", |why| why
                    .trim_end_matches('.'))
            ),
        ),
    }
}

/// The text of the agent's last reply, if it holds any.
fn final_message(child: &Session) -> Option<String> {
    child
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::ModelOutput(output) => Some(text_of(&output.content)),
            _ => None,
        })
        .filter(|text| !text.trim().is_empty())
}

/// Why the agent's turn ended in an error, as its records say last.
fn failure(child: &Session) -> Option<&str> {
    child
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::RequestOutcome(outcome) => {
                outcome.error.as_ref().map(|error| error.message.as_str())
            }
            RecordBody::Error(error) => Some(error.message.as_str()),
            _ => None,
        })
}
