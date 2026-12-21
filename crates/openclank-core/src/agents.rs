//! Agents the model can delegate a task to: the built-in `explorer` and
//! `reviewer`, and the ones written as Markdown files in your agents
//! directory and the project's `.openclank/agents/`. A file's frontmatter
//! gives its name, description, tools and model, and its text is the
//! agent's system prompt; any other field is ignored, so a file can't set a
//! mode. A name in both directories is the project's, and a file named
//! like a built-in agent replaces it. Agents are guidance and grant no
//! permissions: what an agent's calls may do is decided as the session's
//! are.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::iter;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, Yaml};

use crate::permissions::Exclusions;
use crate::provider::ToolSpec;
use crate::redact::Redactor;
use crate::skills::{
    Folders, MAX_BYTES, MAX_DESCRIPTION_CHARS, MAX_NAME_CHARS, field, frontmatter, valid_name,
};
use crate::tools::mcp::{PREFIX, server_rule};

/// The tools an agent can be given, by the names a model calls them: every
/// tool but `delegate`, so an agent delegates to none.
pub const TOOLS: [&str; 11] = [
    "edit",
    "glob",
    "grep",
    "list",
    "read",
    "read_output",
    "shell",
    "stop_command",
    "todo",
    "web_fetch",
    "write",
];

/// The tools that change files, which an agent without them runs with in
/// the background, and the built-in readers lack.
const WRITING: [&str; 2] = ["edit", "write"];

/// The built-in agents' names, descriptions, prompts, and whether they
/// change files.
const BUILT_IN: [(&str, &str, &str, bool); 3] = [
    (
        "explorer",
        "Searches and reads the repository to answer a question about it, without changing files.",
        include_str!("agents/explorer.md"),
        false,
    ),
    (
        "reviewer",
        "Reviews the current changes, or the ones the task names, and reports what it finds, without changing files.",
        include_str!("agents/reviewer.md"),
        false,
    ),
    (
        "worker",
        "Implements a task: changes the files, builds and tests, and reports what it changed.",
        include_str!("agents/worker.md"),
        true,
    ),
];

/// What a model may be named in a file to run on the session's model.
const INHERIT: &str = "inherit";

/// The model an agent's file names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentModel {
    /// None: the roles decide, then the session's model.
    Unset,
    /// `inherit`: the session's model, whatever the roles say.
    Inherit,
    /// As `/model` takes it.
    Named(String),
}

/// The tools an agent may use, by the names a model calls them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentTools {
    /// Every one, a server's included.
    All,
    /// Every one but these.
    AllBut(&'static [&'static str]),
    /// Only these.
    Only {
        /// From [`TOOLS`].
        built_in: Vec<&'static str>,
        /// MCP tools and whole servers, as a rule names them:
        /// `mcp__github__search` or `mcp__github`.
        mcp: Vec<String>,
    },
}

impl AgentTools {
    /// Whether the tool called `name` is among them.
    #[must_use]
    pub fn offer(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::AllBut(left_out) => !left_out.contains(&name),
            Self::Only { built_in, mcp } => {
                built_in.contains(&name)
                    || mcp
                        .iter()
                        .any(|entry| entry == name || server_rule(name) == Some(entry))
            }
        }
    }

    /// The MCP tools and servers listed, when it lists no built-in tool and
    /// none of `served`, the MCP tools the session has; `None` when it
    /// offers one.
    #[must_use]
    pub fn none_of(&self, served: &[ToolSpec]) -> Option<&[String]> {
        match self {
            Self::Only { built_in, mcp }
                if built_in.is_empty() && !served.iter().any(|tool| self.offer(&tool.name)) =>
            {
                Some(mcp)
            }
            Self::All | Self::AllBut(_) | Self::Only { .. } => None,
        }
    }
}

/// One agent the model can delegate to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// What `delegate` names it by: lowercase letters, digits and hyphens.
    pub name: String,
    /// What it is for, as the `delegate` tool lists it, redacted.
    pub description: String,
    /// The tools it may use.
    pub tools: AgentTools,
    /// The model it runs on.
    pub model: AgentModel,
    /// Its system prompt, redacted.
    pub prompt: String,
    /// Its file; `None` for a built-in agent.
    pub path: Option<PathBuf>,
}

/// The agents a session offers, sorted by name.
#[derive(Clone, Debug, Default)]
pub struct Agents {
    agents: Vec<Agent>,
}

impl Agents {
    /// The built-in agents and those `folders` hold, the project's before
    /// yours, with a sentence for each file left out and each tool name
    /// dropped. A file without a valid name and description, too large,
    /// one `exclusions` exclude or unreadable is left out, and so is a
    /// directory that cannot be read; a tool name neither this build's nor
    /// shaped like an MCP tool's or server's is dropped and the agent still
    /// loads. `redactor` applies to an agent's description and prompt.
    #[must_use]
    pub fn discover(
        folders: &Folders,
        exclusions: &Exclusions,
        redactor: &Redactor,
    ) -> (Self, Vec<String>) {
        let mut found = Self::default();
        let mut problems = Vec::new();
        let dirs =
            iter::once(folders.project.join(".openclank/agents")).chain(folders.agents.clone());
        for dir in dirs {
            match files_in(&dir) {
                Ok(files) => {
                    for path in files {
                        match load(&path, exclusions, redactor) {
                            Ok((agent, _)) if found.get(&agent.name).is_some() => {}
                            Ok((agent, dropped)) => {
                                problems.extend(dropped.iter().map(|tool| {
                                    format!(
                                        "the agent {} in {} names no tool {tool} this build has, so it goes without it",
                                        agent.name,
                                        path.display()
                                    )
                                }));
                                found.agents.push(agent);
                            }
                            Err(problem) => problems.push(format!(
                                "the agent in {} is left out: {problem}",
                                path.display()
                            )),
                        }
                    }
                }
                Err(error) => problems.push(format!(
                    "the agents in {} are left out: {error}",
                    dir.display()
                )),
            }
        }
        for (name, description, prompt, writes) in BUILT_IN {
            if found.get(name).is_none() {
                found
                    .agents
                    .push(built_in(name, description, prompt, writes));
            }
        }
        found.agents.sort_by(|a, b| a.name.cmp(&b.name));
        (found, problems)
    }

    /// The agent called `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.name == name)
    }

    /// Each agent, sorted by name.
    #[must_use]
    pub fn as_slice(&self) -> &[Agent] {
        &self.agents
    }

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// The agents' names, in order, as a failed call lists them.
    #[must_use]
    pub fn names(&self) -> String {
        self.agents
            .iter()
            .map(|agent| agent.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Each agent's name and description, a line each, for the `delegate`
    /// tool's description.
    #[must_use]
    pub fn listing(&self) -> String {
        self.agents
            .iter()
            .fold(String::new(), |mut listing, agent| {
                let description: String = agent
                    .description
                    .trim_end()
                    .chars()
                    .take(MAX_DESCRIPTION_CHARS)
                    .collect();
                // Writing to a `String` cannot fail.
                writeln!(listing, "- {}: {description}", agent.name).ok();
                listing
            })
    }

    /// The agent called `name` as its file says now, read again under
    /// `exclusions` and redacted by `redactor`; a built-in agent as it is.
    /// `None` for an agent the session doesn't have, and why when its file
    /// can no longer be used.
    #[must_use]
    pub fn current(
        &self,
        name: &str,
        exclusions: &Exclusions,
        redactor: &Redactor,
    ) -> Option<Result<Agent, String>> {
        let agent = self.get(name)?;
        let Some(path) = &agent.path else {
            return Some(Ok(agent.clone()));
        };
        Some(match load(path, exclusions, redactor) {
            Ok((agent, _)) if agent.name == name => Ok(agent),
            Ok(_) => Err(format!("{} no longer names it {name}", path.display())),
            Err(problem) => Err(format!("{}: {problem}", path.display())),
        })
    }
}

/// A built-in agent.
fn built_in(name: &str, description: &str, prompt: &str, writes: bool) -> Agent {
    Agent {
        name: name.to_owned(),
        description: description.to_owned(),
        tools: if writes {
            AgentTools::All
        } else {
            AgentTools::AllBut(&WRITING)
        },
        model: AgentModel::Unset,
        prompt: prompt.to_owned(),
        path: None,
    }
}

/// The `*.md` files directly in `dir`, sorted; none when it is absent.
fn files_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "md") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The agent the file at `path` describes, with the tool names it gives
/// that this build doesn't have; or why it can't be used.
fn load(
    path: &Path,
    exclusions: &Exclusions,
    redactor: &Redactor,
) -> Result<(Agent, Vec<String>), String> {
    let resolved = fs::canonicalize(path).map_err(|error| error.to_string())?;
    if exclusions.excludes(path) || exclusions.excludes(&resolved) {
        return Err("it is excluded as a secret".to_owned());
    }
    let size = fs::metadata(&resolved)
        .map_err(|error| error.to_string())?
        .len();
    if size > MAX_BYTES {
        return Err(format!("it passes {} KiB", MAX_BYTES / 1024));
    }
    let text = fs::read_to_string(&resolved).map_err(|error| error.to_string())?;
    let (lines, body) = frontmatter(&text).ok_or("it starts with no frontmatter")?;
    let documents = Yaml::load_from_str(&lines.join("\n"))
        .map_err(|error| format!("its frontmatter is not YAML: {error}"))?;
    let fields = documents.into_iter().next().unwrap_or(Yaml::BadValue);
    let name = field(&fields, "name").ok_or("it has no name")?;
    if !valid_name(&name) {
        return Err(format!(
            "its name `{name}` is not 1 to {MAX_NAME_CHARS} lowercase letters, digits and hyphens"
        ));
    }
    let description = field(&fields, "description")
        .filter(|description| !description.trim().is_empty())
        .ok_or("it has no description")?;
    let (tools, dropped) = match fields.as_mapping_get("tools") {
        None => (AgentTools::All, Vec::new()),
        Some(listed) => tools(listed).ok_or("its tools are not a string or a list")?,
    };
    let model = match fields.as_mapping_get("model") {
        None => AgentModel::Unset,
        Some(model) => match model.as_str().ok_or("its model is not a string")? {
            INHERIT => AgentModel::Inherit,
            named => AgentModel::Named(named.to_owned()),
        },
    };
    let agent = Agent {
        name,
        description: redactor.redact(&description).into_owned(),
        tools,
        model,
        prompt: redactor.redact(body.trim()).into_owned(),
        path: Some(path.to_owned()),
    };
    Ok((agent, dropped))
}

/// The tools `listed` names, a comma-separated string or a list, matched to
/// [`TOOLS`] ignoring case or taken as an MCP entry, and the names that are
/// neither; `None` when it is neither a string nor a list of them.
fn tools(listed: &Yaml<'_>) -> Option<(AgentTools, Vec<String>)> {
    let names: Vec<&str> = match listed.as_str() {
        Some(text) => text.split(',').map(str::trim).collect(),
        None => listed
            .as_vec()?
            .iter()
            .map(Yaml::as_str)
            .collect::<Option<_>>()?,
    };
    let mut built_in = Vec::new();
    let mut mcp = Vec::new();
    let mut dropped = Vec::new();
    for name in names.into_iter().filter(|name| !name.is_empty()) {
        if let Some(tool) = TOOLS
            .into_iter()
            .find(|tool| tool.eq_ignore_ascii_case(name))
        {
            if !built_in.contains(&tool) {
                built_in.push(tool);
            }
        } else if let Some(entry) = mcp_entry(name) {
            if !mcp.iter().any(|listed| listed == entry) {
                mcp.push(entry.to_owned());
            }
        } else {
            dropped.push(name.to_owned());
        }
    }
    Some((AgentTools::Only { built_in, mcp }, dropped))
}

/// The MCP tool or whole server `name` names, as a rule names it:
/// `mcp__github__search`, or `mcp__github` also written `mcp__github__*`;
/// `None` when it isn't shaped like one.
fn mcp_entry(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(PREFIX)?;
    let rest = rest
        .strip_suffix("__*")
        .filter(|server| !server.contains("__"))
        .unwrap_or(rest);
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let shaped = match rest.split_once("__") {
        Some((server, tool)) => plain(server) && plain(tool),
        None => plain(rest),
    };
    name.get(..PREFIX.len() + rest.len()).filter(|_| shaped)
}

#[cfg(test)]
mod tests;
