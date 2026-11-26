//! Agents the model can delegate a task to: the built-in `explorer` and
//! `reviewer`, and the ones written as Markdown files in your agents
//! directory and the project's `.openclank/agents/`. A file's frontmatter
//! gives its name, description, tools and model, and its text is the
//! agent's system prompt; any other field is ignored, so a file can't set a
//! mode. A name in both directories is yours, and a file named like a
//! built-in agent replaces it. Agents are guidance and grant no
//! permissions: what an agent's calls may do is decided as the session's
//! are.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, Yaml};

use crate::permissions::Exclusions;
use crate::redact::Redactor;
use crate::skills::{
    MAX_BYTES, MAX_DESCRIPTION_CHARS, MAX_NAME_CHARS, field, frontmatter, valid_name,
};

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
        "Implements a task in its own checkout: changes the files, builds and tests, and reports what it changed.",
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

/// One agent the model can delegate to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// What `delegate` names it by: lowercase letters, digits and hyphens.
    pub name: String,
    /// What it is for, as the `delegate` tool lists it, redacted.
    pub description: String,
    /// The tools it may use, from [`TOOLS`]; `None` for all of them. Empty
    /// when none of the tools its file names exist, which no delegation
    /// runs with.
    pub tools: Option<Vec<&'static str>>,
    /// The model it runs on.
    pub model: AgentModel,
    /// Its system prompt, redacted.
    pub prompt: String,
    /// Its file; `None` for a built-in agent.
    pub path: Option<PathBuf>,
}

impl Agent {
    /// Whether it may change files: its tools aren't named, or `edit` or
    /// `write` is among them.
    #[must_use]
    pub fn writes(&self) -> bool {
        self.tools
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|tool| WRITING.contains(tool)))
    }
}

/// The agents a session offers, sorted by name.
#[derive(Clone, Debug, Default)]
pub struct Agents {
    agents: Vec<Agent>,
}

/// Where a session's agent files are found, and what they are read with.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    /// Your agents directory.
    pub user: Option<&'a Path>,
    /// The project, whose agents are in `.openclank/agents/`.
    pub project: &'a Path,
    /// No agent file may be one these exclude.
    pub exclusions: &'a Exclusions,
    /// Applied to an agent's description and prompt.
    pub redactor: &'a Redactor,
}

impl Agents {
    /// The built-in agents and those `sources` hold, yours before the
    /// project's, with a sentence for each file left out and each tool name
    /// dropped. A file without a valid name and description, too large,
    /// excluded as a secret or unreadable is left out, and so is a
    /// directory that cannot be read; a tool name this build doesn't have
    /// is dropped and the agent still loads.
    #[must_use]
    pub fn discover(sources: &Sources<'_>) -> (Self, Vec<String>) {
        let mut found = Self::default();
        let mut problems = Vec::new();
        let dirs = sources
            .user
            .map(Path::to_owned)
            .into_iter()
            .chain([sources.project.join(".openclank/agents")]);
        for dir in dirs {
            match files_in(&dir) {
                Ok(files) => {
                    for path in files {
                        match load(&path, sources.exclusions, sources.redactor) {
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
                let background = if agent.writes() { "" } else { " (background)" };
                // Writing to a `String` cannot fail.
                writeln!(listing, "- {}{background}: {description}", agent.name).ok();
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
        // A writer has every tool but `delegate`, as an agent naming none.
        tools: (!writes).then(|| {
            TOOLS
                .into_iter()
                .filter(|tool| !WRITING.contains(tool))
                .collect()
        }),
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
        None => (None, Vec::new()),
        Some(listed) => {
            let (tools, dropped) = tools(listed).ok_or("its tools are not a string or a list")?;
            (Some(tools), dropped)
        }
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
/// [`TOOLS`] ignoring case, and the names that match none; `None` when it
/// is neither a string nor a list of them.
fn tools(listed: &Yaml<'_>) -> Option<(Vec<&'static str>, Vec<String>)> {
    let names: Vec<&str> = match listed.as_str() {
        Some(text) => text.split(',').map(str::trim).collect(),
        None => listed
            .as_vec()?
            .iter()
            .map(Yaml::as_str)
            .collect::<Option<_>>()?,
    };
    let mut tools = Vec::new();
    let mut dropped = Vec::new();
    for name in names.into_iter().filter(|name| !name.is_empty()) {
        match TOOLS
            .into_iter()
            .find(|tool| tool.eq_ignore_ascii_case(name))
        {
            Some(tool) if !tools.contains(&tool) => tools.push(tool),
            Some(_) => {}
            None => dropped.push(name.to_owned()),
        }
    }
    Some((tools, dropped))
}

#[cfg(test)]
mod tests;
