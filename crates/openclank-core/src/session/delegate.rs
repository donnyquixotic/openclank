//! Delegation: a `delegate` call runs an agent in a session of its own, with
//! the agent's prompt, tools and model, under this session's mode, rules and
//! session answers as they stand. The agent sees nothing of this
//! conversation, and its records and events carry its own session id. Every
//! agent runs in the background (see [`background`](super::background)): the
//! call returns at once, and its report comes later. In a Git repository
//! with a commit, a writer works in its own checkout, with its own commands
//! and sandbox.

use std::io;
use std::path::Path;
use std::sync::Arc;

use super::commands::{Ending, Refusal};
use super::compact::text_of;
use super::model::{Active, Roles};
use super::{Session, SessionError, Setup};
use crate::agents::{Agent, AgentModel, Agents};
use crate::behavior::agent_prompt;
use crate::permissions::Rules;
use crate::provider::{ModelRef, SystemBlock};
use crate::record::{
    Checkout, ChildOf, Delegated, ErrorClass, ErrorInfo, InputSource, JsonObject, Op,
    PermissionMode, RecordBody, ToolIntent, ToolStatus, TurnEnd, TurnFinished, Writer,
};
use crate::tools::command::CommandBackend;
use crate::tools::{DelegateArgs, FileTools, OutputCollector};
use crate::workspace::worktree::Worktree;

/// What the report says when the agent's last reply holds no text.
const NO_MESSAGE: &str = "The agent finished without a final message.";

/// What `exec`'s model is told of a writer's changes, which nobody can
/// apply in that run.
pub(super) const COPY_IN: &str = "Nobody can apply them in this run, so copy them into the user's folder yourself with `cp`, writing out every path; where `cp` isn't allowed, as on Windows, use `write`. A copy refused only for how it is written may be redone.";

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
            Some(Ok(agent)) if agent.tools.as_ref().is_some_and(Vec::is_empty) => {
                let text = format!(
                    "The agent {} can't be used: none of the tools its file names exist.",
                    agent.name
                );
                return self.not_delegated(op, &text);
            }
            Some(Ok(agent)) => agent,
        };
        if self.running() >= self.max_agents.get() {
            let text = format!(
                "{} agents are running, the most at once; start this one after one of them reports.",
                self.max_agents
            );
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
        // In a Git repository with a commit, a writer gets its own checkout;
        // elsewhere it works in this folder.
        let repository = self
            .files
            .as_ref()
            .and_then(|files| files.workspace().git_root().map(Path::to_owned));
        let mut checkout = None;
        if let (Some(repository), true) = (&repository, agent.writes()) {
            match self.checkout(repository, &label, &writer) {
                Ok(made) => checkout = made,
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
            label: Some(label.clone()),
            checkout: checkout.as_ref().map(|place: &Place| place.record()),
        }))?;
        let mut child = self.child(writer, &agent, model, op, checkout.as_ref())?;
        child.submit(call.task, InputSource::Delegate)?;
        let text = match &checkout {
            Some(place) => place.started(&label, self.ending == Ending::Exec),
            None => format!(
                "Started {label} in the background. Its report comes as a message when it finishes; go on meanwhile, without waiting or checking for it."
            ),
        };
        self.run_in_background(child, label, checkout.map(|place| place.tree));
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
    /// for a writer with a checkout; it keeps that mode while it runs.
    fn child(
        &self,
        writer: Writer,
        agent: &Agent,
        model: Active,
        op: Op,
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
