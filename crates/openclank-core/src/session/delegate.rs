//! Delegation: a `delegate` call runs an agent in a session of its own, with
//! the agent's prompt, tools and model, under this session's mode, rules and
//! session answers as they stand. The agent sees nothing of this
//! conversation, and its records and events carry its own session id. Every
//! agent runs in the background (see [`background`](super::background)): the
//! call returns at once, and its report comes later. Every agent works in
//! this session's folder, with its commands and sandbox, writers beside one
//! another.

use std::sync::Arc;

use super::compact::text_of;
use super::model::{Active, Roles};
use super::{Session, SessionError, Setup};
use crate::agents::{Agent, AgentModel, Agents};
use crate::behavior::agent_prompt;
use crate::provider::{ModelRef, SystemBlock};
use crate::record::{
    ChildOf, Delegated, ErrorClass, ErrorInfo, InputSource, JsonObject, Op, RecordBody, Refusal,
    ToolIntent, ToolStatus, TurnEnd, TurnFinished, Writer,
};
use crate::tools::{DelegateArgs, OutputCollector};

/// What the report says when the agent's last reply holds no text.
const NO_MESSAGE: &str = "The agent finished without a final message.";

impl Session {
    /// Starts the agent `call` names on its task in the background and
    /// answers `op` at once; an agent that can't be run fails the call,
    /// saying why.
    pub(super) fn delegate(
        &mut self,
        op: Op,
        args: JsonObject,
        call: DelegateArgs,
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
            Some(Ok(agent)) => agent,
        };
        let served = self
            .mcp
            .as_ref()
            .map(|servers| servers.tools())
            .unwrap_or_default();
        if let Some(named) = agent.tools.none_of(&served) {
            let named = if named.is_empty() {
                String::new()
            } else {
                format!(": {}", named.join(", "))
            };
            let text = format!(
                "The agent {} can't be used: none of the tools its file names exist in this session{named}.",
                agent.name
            );
            return self.not_delegated(op, &text);
        }
        if self.running() >= self.max_agents.get() {
            let text = match self.max_agents.get() {
                1 => "1 agent is running, the most at once; start this one after it reports."
                    .to_owned(),
                most => format!(
                    "{most} agents are running, the most at once; start this one after one of them reports."
                ),
            };
            return self.not_delegated(op, &text);
        }
        let model = self.model_of(&agent)?;
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: DelegateArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let writer = Writer::create(self.writer.sessions(), Arc::clone(&self.redactor))?;
        let label = self.next_label(&agent.name);
        self.append_synced(RecordBody::Delegated(Delegated {
            op,
            child: writer.session(),
            agent: agent.name.clone(),
            label: label.clone(),
        }))?;
        let mut child = self.child(writer, &agent, model, op)?;
        child.submit(call.task, InputSource::Delegate)?;
        let text = format!(
            "Started {label} in the background. Its report comes as a message when it finishes; go on meanwhile, without waiting or checking for it."
        );
        self.run_in_background(child, label);
        self.finish_call(op, ToolStatus::Ok, None, None, 0, &text)
    }

    /// `text` bounded and redacted as a tool's output is.
    pub(super) fn bounded(&self, text: &str) -> String {
        let mut output = OutputCollector::new(&*self.redactor);
        output.push(text.as_bytes());
        output.finish().shown
    }

    /// The name the next background run of `agent` goes by: its name and
    /// how many times it has run in the background here, `explorer-2` for
    /// the second.
    fn next_label(&self, agent: &str) -> String {
        let runs = self
            .records
            .iter()
            .filter(|record| {
                matches!(&record.body, RecordBody::Delegated(delegated)
                    if delegated.agent == agent)
            })
            .count();
        format!("{agent}-{}", runs + 1)
    }

    /// Fails the call `op` before the agent starts, telling the model why.
    fn not_delegated(&mut self, op: Op, text: &str) -> Result<(), SessionError> {
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: text.to_owned(),
        };
        self.finish_call(op, ToolStatus::Error, None, Some(error), 0, text)
    }

    /// The model `agent` runs on: its file's, or for none the reviewer role
    /// (for the reviewer) and then the agents role, or the session's; and
    /// the session's for `inherit`, or when its file's can't be used, with
    /// a notice naming both.
    fn model_of(&mut self, agent: &Agent) -> Result<Active, SessionError> {
        let session = self.implementer.clone();
        let named = match &agent.model {
            AgentModel::Inherit => return Ok(session),
            AgentModel::Unset => {
                let reviewer = self
                    .roles
                    .reviewer
                    .as_ref()
                    .filter(|_| agent.name == "reviewer");
                return Ok(reviewer
                    .or(self.roles.agents.as_ref())
                    .cloned()
                    .unwrap_or(session));
            }
            AgentModel::Named(named) => named,
        };
        let opened = named
            .parse::<ModelRef>()
            .map_err(|error| error.to_string())
            .and_then(|model| self.open_model(&model));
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
    /// session's mode, rules, session answers and fallback model as they
    /// stand; it keeps that mode while it runs.
    fn child(
        &self,
        writer: Writer,
        agent: &Agent,
        model: Active,
        op: Op,
    ) -> Result<Self, SessionError> {
        let setup = Setup {
            workspace: self.workspace.clone(),
            mode: self.mode(),
            rules: (*self.rules).clone(),
            rule_files: self.rule_files.clone(),
            model: model.binding(),
            provider: model.provider,
            prices: model.prices,
            models: Arc::clone(&self.models),
            // Unmarked, so the guidance and skills each turn adds after the
            // prompt fall inside the cached prefix too.
            system: vec![SystemBlock {
                text: agent_prompt(&agent.prompt),
                cache_boundary: false,
            }],
            limits: self.limits,
            files: self
                .files
                .as_ref()
                .map(|files| Arc::new(files.for_new_session())),
            shell: self.shell.clone(),
            fetcher: self.fetcher.clone(),
            mcp: self.mcp.clone(),
            skills: self.skills.clone(),
            agents: Agents::default(),
            folders: None,
            left_out: Vec::new(),
            roles: Roles::default(),
            max_agents: self.max_agents,
            // An agent's calls meet your tool hooks too; `Stop` is the
            // session's alone.
            hooks: Arc::clone(&self.hooks),
            hook_runner: self.hook_runner.clone(),
            pause: Arc::clone(&self.pause),
        };
        let mut child = Self::new(writer, Vec::new(), setup, Arc::clone(&self.events))?;
        // It starts with the answers this session took, and takes the rest.
        child.lasting = Arc::clone(&self.lasting);
        child.lasting_taken = self.lasting_taken;
        child.agent_tools.clone_from(&agent.tools);
        child.agent_type = Some(agent.name.clone());
        child.limit.clone_from(&self.limit);
        child.outside_reads.clone_from(&self.outside_reads);
        child.ending = self.ending;
        child.roles.fallback.clone_from(&self.roles.fallback);
        child.quit.clone_from(&self.quit);
        child.parent = Some(ChildOf {
            parent: self.writer.session(),
            op,
        });
        child.begin()?;
        Ok(child)
    }
}

/// What the model is told of an agent whose turn `finished` or failed.
pub(super) fn ending(child: &Session, finished: &TurnFinished) -> String {
    match finished.reason {
        TurnEnd::Completed => final_message(child).unwrap_or_else(|| NO_MESSAGE.to_owned()),
        TurnEnd::Cancelled | TurnEnd::Error | TurnEnd::Interrupted => format!(
            "The agent failed: {}. Any changes it made remain.",
            failure(child).map_or("its turn ended in an error", |why| why
                .trim_end_matches('.'))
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

/// Why the agent's turn ended in an error, as its records say last; the
/// line that it moved to the fallback model is no reason.
fn failure(child: &Session) -> Option<&str> {
    child
        .records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::RequestOutcome(outcome) => {
                outcome.error.as_ref().map(|error| error.message.as_str())
            }
            RecordBody::Error(error) if !error.is(Refusal::Fallback) => {
                Some(error.message.as_str())
            }
            _ => None,
        })
}
