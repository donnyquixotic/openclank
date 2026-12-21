//! The `/` menu: the interface's commands and the skills in groups, narrowed
//! to the names that start with what you typed. Tab completes the selected
//! name, and Enter sends it, or puts it in the input when it needs more.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use crate::mark;
use crate::row::Row;
use crate::screen;

/// The most entries shown at once.
const SHOWN: usize = 10;

/// A group of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Session,
    Settings,
    Skills,
}

impl Group {
    const fn heading(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Settings => "Settings",
            Self::Skills => "Skills",
        }
    }
}

/// A command or a skill, as the menu and `/help` show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry<'a> {
    pub(crate) group: Group,
    /// Without its `/`.
    pub(crate) name: &'a str,
    /// What may follow the name: `[text]` when it may be left out,
    /// `<task>` when it's needed, and empty when nothing follows.
    pub(crate) usage: &'a str,
    pub(crate) says: &'a str,
}

impl Entry<'_> {
    /// `/name`, then its usage.
    pub(crate) fn label(&self) -> String {
        if self.usage.is_empty() {
            format!("/{}", self.name)
        } else {
            format!("/{} {}", self.name, self.usage)
        }
    }
}

/// The interface's commands and the built-in skills, in the menu's order.
pub(crate) const ENTRIES: [Entry<'static>; 30] = [
    entry(
        Group::Session,
        "plan",
        "<task>",
        "explore in read mode and propose a plan to accept",
    ),
    entry(
        Group::Session,
        "goal",
        "[condition]",
        "keep working until the condition is met; /goal clear stops",
    ),
    entry(
        Group::Session,
        "remote",
        "[line]",
        "use this session from your phone",
    ),
    entry(
        Group::Session,
        "init",
        "[text]",
        "have the model draft an AGENTS.md",
    ),
    entry(
        Group::Session,
        "resume",
        "[number]",
        "pick one of this folder's other sessions to resume",
    ),
    entry(
        Group::Session,
        "clear",
        "",
        "start a new conversation; this one stays for /resume",
    ),
    entry(
        Group::Session,
        "compact",
        "[focus]",
        "summarize the earlier turns, keeping what you name",
    ),
    entry(
        Group::Session,
        "undo",
        "",
        "put back the files the last turn changed; again for the turn before",
    ),
    entry(
        Group::Session,
        "diff",
        "",
        "the working tree's changes, untracked files included",
    ),
    entry(
        Group::Session,
        "find",
        "<words>",
        "search the conversation or the open thread, in the full-screen view",
    ),
    entry(
        Group::Session,
        "fork",
        "",
        "continue in a copy of the conversation, whole or from one of your messages",
    ),
    entry(
        Group::Session,
        "tasks",
        "",
        "what needs you, the agents and commands in the background, the todo list",
    ),
    entry(Group::Session, "cost", "", "what this session has spent"),
    entry(Group::Session, "exit", "", "quit; /quit does too"),
    entry(
        Group::Settings,
        "model",
        "[name]",
        "pick a model, or switch to the one named; Tab completes it",
    ),
    entry(
        Group::Settings,
        "setup",
        "",
        "add an endpoint and a model, or change a key",
    ),
    entry(
        Group::Settings,
        "effort",
        "",
        "pick how hard this session's model reasons",
    ),
    entry(
        Group::Settings,
        "theme",
        "",
        "pick the colours: auto, dark, light or the terminal's",
    ),
    entry(
        Group::Settings,
        "permissions",
        "[mode]",
        "pick a mode; see, add or remove rules",
    ),
    entry(
        Group::Settings,
        "config",
        "",
        "change your settings, or see the version, model and files in use",
    ),
    entry(
        Group::Settings,
        "mcp",
        "[add|remove]",
        "the MCP servers and whether they started; add or remove one, or add Context7",
    ),
    entry(
        Group::Settings,
        "doctor",
        "",
        "check the endpoints, keys and sandbox",
    ),
    entry(Group::Settings, "help", "", "the commands and keys"),
    entry(
        Group::Skills,
        "review",
        "[text]",
        "have the reviewer agent review the current changes",
    ),
    entry(
        Group::Skills,
        "fix",
        "[text]",
        "fix what you name, or the last review's findings",
    ),
    entry(
        Group::Skills,
        "test",
        "[text]",
        "run the tests and explain any failure",
    ),
    entry(
        Group::Skills,
        "commit",
        "[text]",
        "commit the changes in the repository's own style",
    ),
    entry(
        Group::Skills,
        "pr",
        "[text]",
        "push the branch and open a pull request",
    ),
    entry(
        Group::Skills,
        "create-skill",
        "[text]",
        "write a new skill for this project",
    ),
    entry(
        Group::Skills,
        "create-agent",
        "[text]",
        "write a new agent for this project",
    ),
];

const fn entry(
    group: Group,
    name: &'static str,
    usage: &'static str,
    says: &'static str,
) -> Entry<'static> {
    Entry {
        group,
        name,
        usage,
        says,
    }
}

/// What a key did to the open menu.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Chose {
    /// The selection moved, or Esc closed the menu.
    Nothing,
    /// The input becomes this line: Tab, or Enter on a command that needs
    /// more.
    Fill(String),
    /// Enter: this line is sent.
    Send(String),
}

/// The menu over a typed `/name`.
#[derive(Debug, Default)]
pub(crate) struct Menu {
    /// Your skills and the project's: each name, and the first line of
    /// what it's for.
    skills: Vec<(String, String)>,
    /// Among the entries that match.
    selected: usize,
    /// Esc closed it, or Up or Down recalled the line, until the input
    /// changes.
    closed: bool,
}

impl Menu {
    /// A menu listing `skills` after the built-in ones, each a name and
    /// what it's for.
    pub(crate) fn new(skills: Vec<(String, String)>) -> Self {
        Self {
            skills,
            ..Self::default()
        }
    }

    /// The entries whose names start with the name `typed` holds, when it
    /// is a `/` and a name, without a space or a new line yet. A built-in
    /// skill that one of yours replaces is left out.
    fn matches(&self, typed: &str) -> Vec<Entry<'_>> {
        let Some(name) = typed
            .strip_prefix('/')
            .filter(|name| !name.contains(char::is_whitespace))
        else {
            return Vec::new();
        };
        let yours = self.skills.iter().map(|(name, says)| Entry {
            group: Group::Skills,
            name,
            usage: "",
            says,
        });
        ENTRIES
            .into_iter()
            .filter(|entry| {
                entry.group != Group::Skills
                    || self.skills.iter().all(|(yours, _)| yours != entry.name)
            })
            .chain(yours)
            .filter(|entry| entry.name.starts_with(name))
            .collect()
    }

    /// Whether `name` is a command or a skill, the menu's or yours.
    pub(crate) fn knows(&self, name: &str) -> bool {
        ENTRIES.iter().any(|entry| entry.name == name)
            || self.skills.iter().any(|(yours, _)| yours == name)
    }

    /// Whether the menu shows over `typed`.
    pub(crate) fn is_open(&self, typed: &str) -> bool {
        !self.closed && !self.matches(typed).is_empty()
    }

    /// Opens the menu again as the input changed to `typed`, on the entry
    /// it names exactly, or else the first.
    pub(crate) fn edited(&mut self, typed: &str) {
        let exact = typed.strip_prefix('/');
        self.selected = self
            .matches(typed)
            .iter()
            .position(|entry| Some(entry.name) == exact)
            .unwrap_or(0);
        self.closed = false;
    }

    /// Closes the menu until the input changes.
    pub(crate) const fn close(&mut self) {
        self.closed = true;
    }

    /// Whether `code` is one of the open menu's keys.
    pub(crate) const fn takes(code: KeyCode) -> bool {
        matches!(
            code,
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Enter | KeyCode::Esc
        )
    }

    /// What `code` does to the menu open over `typed`.
    pub(crate) fn key(&mut self, code: KeyCode, typed: &str) -> Chose {
        let matches = self.matches(typed);
        let Some(selected) = matches.get(self.selected) else {
            return Chose::Nothing;
        };
        match code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(matches.len() - 1),
            KeyCode::Tab => return Chose::Fill(format!("/{} ", selected.name)),
            KeyCode::Enter if selected.usage.starts_with('<') => {
                return Chose::Fill(format!("/{} ", selected.name));
            }
            KeyCode::Enter => return Chose::Send(format!("/{}", selected.name)),
            KeyCode::Esc => self.close(),
            _ => {}
        }
        Chose::Nothing
    }

    /// The menu over `typed` in `width` cells: up to [`SHOWN`] entries
    /// around the selected one under their groups' headings, then its
    /// keys; with where among them the selected entry is.
    pub(crate) fn rows(&self, typed: &str, width: u16) -> (Vec<Row>, Option<usize>) {
        let matches = self.matches(typed);
        let first = self
            .selected
            .saturating_sub(SHOWN / 2)
            .min(matches.len().saturating_sub(SHOWN));
        let shown = &matches[first..matches.len().min(first + SHOWN)];
        let labels: Vec<String> = shown.iter().map(Entry::label).collect();
        let label_width = labels.iter().map(String::len).max().unwrap_or(0);
        let mut rows = Vec::new();
        let (mut group, mut selected) = (None, None);
        for ((index, entry), label) in (first..).zip(shown).zip(&labels) {
            if group != Some(entry.group) {
                group = Some(entry.group);
                rows.push(Row::plain(entry.group.heading()));
            }
            let (selector, style) = if index == self.selected {
                selected = Some(rows.len());
                (mark::selector(), Style::new().add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::new())
            };
            let line = format!("{selector}{label:label_width$}  {}", entry.says);
            let mut row = Row::default();
            row.push(&screen::cut(&line, width), style);
            rows.push(row);
        }
        let sep = mark::separator();
        rows.push(Row::plain(&format!(
            "{} move{sep}Tab complete{sep}Enter run{sep}Esc close",
            mark::arrows()
        )));
        (rows, selected)
    }
}

#[cfg(test)]
mod tests;
