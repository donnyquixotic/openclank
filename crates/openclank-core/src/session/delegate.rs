//! Delegation: a `delegate` call runs an agent in a session of its own, with
//! the agent's prompt, tools and model, under this session's mode, rules and
//! session answers as they stand. The agent sees nothing of this
//! conversation, and its records and events carry its own session id. An
//! agent without `edit` or `write`, and in a Git repository with a commit
//! any agent, runs in the background (see [`background`](super::background)):
//! the call returns at once, and its report comes later. A writer there
//! works in its own checkout, with its own commands and sandbox. Elsewhere
//! a writer's final message is the call's result; while it runs, this
//! session serves the front-end, passing the agent's approval answers on to
//! it and queuing input for the next turn here. The two share one mode, so
//! a switch, `/plan` or an answer that allows edits for the rest of the
//! session holds for both in the order they happen.

use std::future::poll_fn;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::commands::{DRAIN_LIMIT, Ending, Refusal};
use super::compact::text_of;
use super::inbox::{Inbound, Woke};
use super::model::{Active, Roles};
use super::{Session, SessionError, Setup};
use crate::agents::{Agent, AgentModel, Agents};
use crate::behavior::agent_prompt;
use crate::frontend::Command;
use crate::permissions::Rules;
use crate::provider::{ModelRef, SystemBlock};
use crate::record::{
    Checkout, ChildOf, Delegated, ErrorClass, ErrorInfo, InputSource, JsonObject, ModeSet, Op,
    PermissionMode, RecordBody, ToolIntent, ToolStatus, TurnEnd, TurnFinished, Writer,
};
use crate::tools::command::CommandBackend;
use crate::tools::{DelegateArgs, FileTools, OutputCollector};
use crate::workspace::worktree::Worktree;

/// What the call returns when the agent's last reply holds no text.
const NO_MESSAGE: &str = "The agent finished without a final message.";

/// What `exec`'s model is told of a writer's changes, which nobody can
/// apply in that run.
pub(super) const COPY_IN: &str = "Nobody can apply them in this run, so copy them into the user's folder yourself with `cp`, writing out every path; where `cp` isn't allowed, as on Windows, use `write`. A copy refused only for how it is written may be redone.";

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
        // A writer runs in the background in its own checkout, in a Git
        // repository with a commit; elsewhere it runs as before.
        let repository = self
            .files
            .as_ref()
            .and_then(|files| files.workspace().git_root().map(Path::to_owned));
        let background = !agent.writes() || repository.is_some();
        if background && self.running() >= self.max_agents.get() {
            let text = format!(
                "{} agents are running, the most at once; start this one after one of them reports.",
                self.max_agents
            );
            return self.not_delegated(op, &text);
        }
        let model = self.model_of(&agent)?;
        let started = Instant::now();
        self.append_synced(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: DelegateArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let writer = Writer::create(self.writer.sessions(), Arc::clone(&self.redactor))?;
        let mut label = background.then(|| self.next_label(&agent.name));
        let mut checkout = None;
        if let (Some(repository), Some(named), true) = (&repository, &label, agent.writes()) {
            match self.checkout(repository, named, &writer) {
                Ok(Some(made)) => checkout = Some(made),
                // Before a first commit, a writer runs as before.
                Ok(None) => label = None,
                Err(error) => {
                    let text = format!(
                        "The agent {} can't get its own checkout: {error}.",
                        agent.name
                    );
                    return self.not_delegated(op, &text);
                }
            }
        }
        self.append_synced(RecordBody::Delegated(Delegated {
            op,
            child: writer.session(),
            agent: agent.name.clone(),
            label: label.clone(),
            checkout: checkout.as_ref().map(|place: &Place| place.record()),
        }))?;
        let mut child = self.child(
            writer,
            &agent,
            model,
            op,
            label.is_some(),
            checkout.as_ref(),
        )?;
        child.submit(call.task, InputSource::Delegate)?;
        if let Some(label) = label {
            let text = match &checkout {
                Some(place) => place.started(&label, self.ending == Ending::Exec),
                None => format!(
                    "Started {label} in the background. Its report comes as a message when it finishes; go on meanwhile, without waiting or checking for it."
                ),
            };
            self.run_in_background(child, label, checkout.map(|place| place.tree));
            return self.finish_call(op, ToolStatus::Ok, None, None, 0, &text);
        }
        let finished = self.run_child(&mut child, cancel).await;
        // The agent's commands end with its run.
        child.end_commands().await?;
        let finished = finished?;
        self.take_answers()?;
        let (status, text) = ending(&child, finished);
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let shown = self.bounded(&text);
        self.finish_call(op, status, None, None, duration_ms, &shown)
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
                    if delegated.agent == agent && delegated.label.is_some())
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

    /// A checkout for the writer `label` on `writer` in `repository`, with
    /// its workspace, tools and commands there; `None` before a first
    /// commit.
    fn checkout(
        &self,
        repository: &Path,
        label: &str,
        writer: &Writer,
    ) -> io::Result<Option<Place>> {
        let Some(files) = &self.files else {
            return Ok(None);
        };
        let id = writer.session().to_string();
        let slug = format!("{label}-{}", &id[id.len().saturating_sub(4)..]);
        let Some(tree) = Worktree::make(repository, &slug)? else {
            return Ok(None);
        };
        // A checkout made for a writer that can't start goes again.
        self.equip(repository, files, tree.clone())
            .map_err(|error| match tree.remove() {
                Ok(()) => error,
                Err(left) => io::Error::other(format!(
                    "{error}, and its checkout at {} couldn't be removed: {left}",
                    tree.path.display()
                )),
            })
            .map(Some)
    }

    /// The workspace, file tools, commands and rules of a writer in
    /// `tree`, checked so that in full-auto its own sandbox runs.
    fn equip(&self, repository: &Path, files: &FileTools, tree: Worktree) -> io::Result<Place> {
        let uncommitted = Worktree::uncommitted(repository)?;
        let mut workspace = files.workspace().elsewhere(&tree.path)?;
        let shell = self
            .shell
            .as_ref()
            .map(|shell| shell.in_workspace(&mut workspace))
            .transpose()?;
        if self.mode() == PermissionMode::FullAuto
            && let Some(shell) = &shell
        {
            shell.full_auto().map_err(io::Error::other)?;
        }
        let rules = self
            .rules
            .for_checkout(repository, &tree.path)
            .map_err(io::Error::other)?;
        Ok(Place {
            root: workspace.root().display().to_string(),
            files: Arc::new(files.for_workspace(workspace)),
            shell,
            rules,
            tree,
            uncommitted,
        })
    }

    /// The agent's session on `writer`, started by the call `op`, with the
    /// session's mode, rules and session answers as they stand, in `place`
    /// for a writer with a checkout. A background agent keeps its mode; any
    /// other shares this session's.
    fn child(
        &self,
        writer: Writer,
        agent: &Agent,
        model: Active,
        op: Op,
        background: bool,
        place: Option<&Place>,
    ) -> Result<Self, SessionError> {
        let setup = Setup {
            workspace: place.map_or_else(|| self.workspace.clone(), |place| place.root.clone()),
            mode: self.mode(),
            rules: place.map_or_else(|| (*self.rules).clone(), |place| place.rules.clone()),
            rule_files: self.rule_files.clone(),
            model: model.binding(),
            provider: model.provider,
            prices: model.prices,
            models: Arc::clone(&self.models),
            system: vec![SystemBlock {
                text: agent_prompt(&agent.prompt),
                cache_boundary: true,
            }],
            limits: self.limits,
            files: match place {
                Some(place) => Some(Arc::clone(&place.files)),
                None => self
                    .files
                    .as_ref()
                    .map(|files| Arc::new(files.for_new_session())),
            },
            shell: match place {
                Some(place) => place.shell.clone(),
                None => self.shell.clone(),
            },
            fetcher: self.fetcher.clone(),
            mcp: self.mcp.clone(),
            skills: self.skills.clone(),
            agents: Agents::default(),
            roles: Roles::default(),
            max_agents: self.max_agents,
            // An agent's calls meet your tool hooks too; `Stop` is the
            // session's alone.
            hooks: Arc::clone(&self.hooks),
            hook_runner: self.hook_runner.clone(),
            pause: Arc::clone(&self.pause),
        };
        let mut child = Self::new(writer, Vec::new(), setup, Arc::clone(&self.events))?;
        if !background {
            child.mode = Arc::clone(&self.mode);
        }
        // It starts with the answers this session took, and takes the rest.
        child.lasting = Arc::clone(&self.lasting);
        child.lasting_taken = self.lasting_taken;
        child.agent_tools.clone_from(&agent.tools);
        child.agent_type = Some(agent.name.clone());
        child.limit.clone_from(&self.limit);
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
    /// approval answers go to the agent, and everything else is handled
    /// here, as during any call.
    async fn run_child(
        &mut self,
        child: &mut Self,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let (forward, inbox) = mpsc::channel(DRAIN_LIMIT);
        // Without a front-end, the agent has none either.
        child.inbox = self.inbox.is_some().then_some(inbox);
        let mut forward = Some(forward);
        let id = child.writer.session();
        // Boxed, since a turn may run this delegation's turn in turn.
        let mut running = Box::pin(child.run_turn(cancel));
        loop {
            let inbound = match self.inbound_or(|cx| running.as_mut().poll(cx)).await {
                Woke::Other(finished) => return finished,
                Woke::Inbound(inbound) => inbound,
                Woke::Cancelled => continue,
            };
            match inbound {
                Inbound::Command(
                    command @ (Command::Answer {
                        session: Some(session),
                        ..
                    }
                    | Command::AnswerAlways {
                        session: Some(session),
                        ..
                    }
                    | Command::StopCommand {
                        session: Some(session),
                        ..
                    }),
                ) if session == id => {
                    // The agent takes each answer as it comes, so a full
                    // channel means answers no prompt is waiting for.
                    let sent = forward
                        .as_ref()
                        .is_some_and(|forward| forward.try_send(command).is_ok());
                    if !sent {
                        self.refuse(Refusal::Answer, "the agent can't take that answer now")?;
                    }
                    // The agent takes the answer before the next command is
                    // handled here, so their effects keep the order sent.
                    if let Poll::Ready(finished) =
                        poll_fn(|cx| Poll::Ready(running.as_mut().poll(cx))).await
                    {
                        return finished;
                    }
                }
                Inbound::Closed => {
                    forward = None;
                    self.handle(Inbound::Closed, Some(cancel))?;
                }
                inbound @ Inbound::Command(_) => self.handle(inbound, Some(cancel))?,
            }
        }
    }

    /// Takes the lasting answers the agent gave, and records the mode they
    /// share, which an answer of its may have switched.
    fn take_answers(&mut self) -> Result<(), SessionError> {
        self.take_lasting()?;
        let mode = self.mode();
        if self.fold()?.mode != Some(mode) {
            self.append(RecordBody::Mode(ModeSet { mode }))?;
        }
        Ok(())
    }
}

/// How the call ends for an agent whose turn `finished`, and what the model
/// is told.
pub(super) fn ending(child: &Session, finished: TurnFinished) -> (ToolStatus, String) {
    match finished.reason {
        TurnEnd::Completed => {
            let text = final_message(child);
            (
                ToolStatus::Ok,
                text.unwrap_or_else(|| NO_MESSAGE.to_owned()),
            )
        }
        TurnEnd::Cancelled => (ToolStatus::Cancelled, STOPPED.to_owned()),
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

/// Where a writer works: its checkout, with its workspace, file tools and
/// commands there.
struct Place {
    root: String,
    files: Arc<FileTools>,
    shell: Option<Arc<dyn CommandBackend>>,
    /// The session's, with the secret exclusions covering the checkout.
    rules: Rules,
    tree: Worktree,
    /// The files of the user's that changed since the last commit, which
    /// the checkout lacks.
    uncommitted: usize,
}

impl Place {
    fn record(&self) -> Checkout {
        Checkout {
            path: self.tree.path.display().to_string(),
            branch: self.tree.branch.clone(),
            base: self.tree.base.clone(),
        }
    }

    /// What the model is told of the writer `label` it started here, in
    /// `exec` when `exec` says so.
    fn started(&self, label: &str, exec: bool) -> String {
        let missing = match self.uncommitted {
            0 => String::new(),
            1 => " The 1 uncommitted change in the user's folder isn't there.".to_owned(),
            count => format!(" The {count} uncommitted changes in the user's folder aren't there."),
        };
        let stay = if exec {
            format!("Its changes stay there. {COPY_IN}")
        } else {
            "Its changes stay there until the user applies them.".to_owned()
        };
        format!(
            "Started {label} in the background, in its own checkout at {} on branch {}, from the last commit.{missing} {stay} Its report comes as a message when it finishes; go on meanwhile, without waiting or checking for it.",
            self.tree.path.display(),
            self.tree.branch
        )
    }
}
