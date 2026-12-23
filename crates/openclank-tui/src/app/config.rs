//! `/config`'s panel, in two tabs that Tab or the side arrows switch. The
//! Config tab lists the settings with their values in your configuration
//! file. Enter on one lists its choices, and picking one saves it at once
//! and applies it to this session, except for the default model and mode,
//! which apply from the next start, and the agents at once, which apply at
//! the next session. The Status tab shows the version, the model, the
//! sandbox, and the files and endpoints in use. Esc closes the choices,
//! then the panel.

use std::iter;
use std::num::NonZeroUsize;

use openclank_core::session::MOST_AGENTS;

use openclank_core::frontend::{Command, ModelRole, View};
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::ModelRef;
use openclank_core::record::{Effort, PermissionMode};
use openclank_core::tools::command::AutoRuns;
use openclank_core::tools::mcp::CONTEXT7_OFFER;

use super::{App, McpStart, Next, Open, Picking, SandboxCheck};
use crate::mark;
use crate::picker::Picker;
use crate::row::Row;
use crate::settings::{
    Change, Screen, ServersChanged, Setting, UsageShown, effort_name, screen_name, theme_name,
    usage_name, view_name,
};
use crate::status::{NO_SANDBOX, mode_name};
use crate::theme::{self, Theme};

const MODES: [ModeChoice; 5] = [
    ModeChoice::Mode(PermissionMode::Read),
    ModeChoice::Mode(PermissionMode::Ask),
    ModeChoice::Mode(PermissionMode::Allow),
    ModeChoice::Mode(PermissionMode::Auto),
    ModeChoice::AutoWithoutSandbox,
];

/// The effort levels, lowest first.
pub(super) const EFFORTS: [Effort; 4] = [Effort::Low, Effort::Medium, Effort::High, Effort::Max];

const VIEWS: [View; 3] = [View::Minimal, View::Normal, View::Verbose];

const SCREENS: [Screen; 2] = [Screen::Fullscreen, Screen::Scrollback];

/// What the status line can show of the session's use, in the list's order.
const USAGES: [UsageShown; 3] = [UsageShown::Cost, UsageShown::Tokens, UsageShown::Both];

const THEMES: [Theme; 4] = [Theme::Auto, Theme::Dark, Theme::Light, Theme::Terminal];

/// When the default mode chosen applies.
const MODE_APPLIES: &str =
    "Applies from the next start. The mode in force stays, also after /clear.";

/// How wide a setting's name is on its line.
const LABEL_WIDTH: usize = 17;

/// The panel's tabs, in order.
const TABS: [&str; 2] = ["Config", "Status"];

/// How wide a name is on a Status line.
const STATUS_WIDTH: usize = 9;

impl App {
    /// Opens the panel on `selected`, from the file as it is now; a file
    /// that can't be read is reported, and nothing opens.
    pub(super) fn open_panel(&mut self, selected: Setting) {
        let Some(personal) = &self.personal else {
            self.open_status();
            return;
        };
        match personal.read() {
            Ok(values) => {
                self.values = values;
                let items = Setting::ALL
                    .iter()
                    .map(|&setting| {
                        let value = self
                            .current(setting)
                            .map_or_else(|| "not set".to_owned(), |current| self.label(&current));
                        format!("{:<LABEL_WIDTH$}{value}", setting.label())
                    })
                    .collect();
                let index = Setting::ALL.iter().position(|&setting| setting == selected);
                self.picker = Picker::new("Settings:", items, index.unwrap_or(0))
                    .map(|picker| Open::Picker(picker.tabbed(&TABS, 0), Picking::Settings));
            }
            Err(error) => self.transcript.notice(&[&format!(
                "The settings can't be changed until the file is fixed: {error}"
            )]),
        }
    }

    /// Whether the session's model takes an effort level.
    fn model_reasons(&self) -> bool {
        self.status
            .model()
            .and_then(|model| model.parse::<ModelRef>().ok())
            .zip(self.reasoning.as_ref())
            .is_some_and(|(model, reasons)| reasons(&model))
    }

    /// Lists the effort levels `/effort` sets for this session, the one in
    /// force marked, or says the model takes none.
    pub(super) fn pick_effort(&mut self) {
        if !self.model_reasons() {
            let model = self.status.model().unwrap_or("This model");
            self.transcript
                .notice(&[format!("{model} takes no effort level.")]);
            return;
        }
        let levels: Vec<Option<Effort>> = iter::once(None).chain(EFFORTS.map(Some)).collect();
        let current = levels
            .iter()
            .position(|level| *level == self.status.effort())
            .unwrap_or(0);
        let items = levels
            .iter()
            .map(|level| self.label(&Change::Effort(*level)))
            .collect();
        self.picker = Picker::new("Effort for this session:", items, current)
            .map(|picker| Open::Picker(picker.with_current(current), Picking::Effort));
    }

    /// Opens the Status tab: the version, the session's model, what the
    /// start found of the sandbox, then the files and endpoints in use.
    pub(super) fn open_status(&mut self) {
        let model = self.status.model().unwrap_or("none");
        let sandbox = match (self.status.mode(), &self.sandbox) {
            (Some(ModeChoice::AutoWithoutSandbox), _) => "off: auto runs commands as you",
            (_, SandboxCheck::NotChecked) => "checked when you switch to auto",
            (_, SandboxCheck::Ready) => "ready",
            (_, SandboxCheck::Unavailable(why)) => why,
        };
        let network = if self.status.auto == AutoRuns::SandboxedWithNetwork {
            format!("{}network on", mark::separator())
        } else {
            String::new()
        };
        let lines = [
            ("Version", env!("CARGO_PKG_VERSION").to_owned()),
            ("Model", model.to_owned()),
            ("Sandbox", format!("{sandbox}{network}")),
        ]
        .into_iter()
        .map(|(name, value)| format!("{name:<STATUS_WIDTH$}{value}"))
        .chain(self.details.iter().cloned())
        .collect();
        self.picker = Picker::new("", lines, 0)
            .map(|picker| Open::Picker(picker.tabbed(&TABS, 1).read_only(), Picking::Status));
    }

    /// Lists the MCP servers in your configuration and what the start found
    /// of each, or how to add one.
    pub(super) fn list_mcp(&mut self) {
        let width = self
            .mcp
            .iter()
            .map(|(name, _)| name.len())
            .max()
            .unwrap_or(0)
            + 2;
        let mut lines: Vec<String> = if self.mcp.is_empty() {
            vec![
                "None yet. Add one with: /mcp add <name> -- <command> [args...]".to_owned(),
                "or, at an address:      /mcp add <name> --url <url>".to_owned(),
            ]
        } else {
            self.mcp
                .iter()
                .map(|(name, start)| format!("{name:<width$}{}", found(start)))
                .collect()
        };
        if !self.mcp.iter().any(|(name, _)| name == "context7") {
            lines.push(CONTEXT7_OFFER.to_owned());
            lines.push("Add it with: /mcp context7".to_owned());
        }
        self.picker = Picker::new("MCP servers:", lines, 0)
            .map(|picker| Open::Picker(picker.read_only(), Picking::Mcp));
    }

    /// `/mcp` and the words after it, `None` when a quote among them isn't
    /// closed: the list, or a change to it.
    pub(super) fn mcp_command(&mut self, words: Option<Vec<String>>) -> Option<Command> {
        match words {
            Some(words) if words.is_empty() => {
                self.list_mcp();
                None
            }
            Some(words) => self.change_servers(&words),
            None => {
                self.transcript.notice(&[crate::command::MCP_USAGE]);
                None
            }
        }
    }

    /// `/mcp` followed by `words`: changes your MCP servers, then ends this
    /// session to open it again with them, unless something runs.
    fn change_servers(&mut self, words: &[String]) -> Option<Command> {
        if self.busy("/mcp") {
            return None;
        }
        let changed = self.personal.as_ref().map_or_else(
            || Err("There's no configuration directory to keep a server in.".to_owned()),
            |personal| personal.change_servers(words),
        );
        match changed {
            Ok(changed) => {
                self.next = Some(Next::Reopen(changed));
                Some(Command::Quit)
            }
            Err(why) => {
                self.transcript.notice(&[why]);
                None
            }
        }
    }

    /// Says what `changed` did, with what the start found of a server
    /// added.
    pub fn servers_changed(&mut self, changed: &ServersChanged) {
        let mut line = match changed {
            ServersChanged::Added { name, allowed, .. } => {
                let allowed = allowed
                    .then_some(", and allowed its tools")
                    .unwrap_or_default();
                let listed = self.mcp.iter().find(|(listed, _)| listed == name);
                match listed.map_or(&McpStart::NotHere, |(_, start)| start) {
                    McpStart::Failed(why) => format!(
                        "Added MCP server `{name}`{allowed}; it didn't start: {why}. /mcp remove {name} takes it out."
                    ),
                    start => format!("Added MCP server `{name}`{allowed}: {}.", found(start)),
                }
            }
            ServersChanged::Removed { name, rule } => {
                let rule = rule.then_some(", and the rule that allowed its tools");
                format!("Removed MCP server `{name}`{}.", rule.unwrap_or_default())
            }
        };
        let (ServersChanged::Added { name, .. } | ServersChanged::Removed { name, .. }) = changed;
        let others_started = self
            .mcp
            .iter()
            .any(|(listed, start)| listed != name && matches!(start, McpStart::Started(_)));
        if others_started {
            line.push_str(" The other MCP servers started again.");
        }
        if let ServersChanged::Added {
            note: Some(note), ..
        } = changed
        {
            line.push(' ');
            line.push_str(note);
        }
        self.transcript.notice(&[line]);
    }

    /// Lists the choices for `setting`, or goes back to the panel when it
    /// has none.
    pub(super) fn open_choices(&mut self, setting: Setting) {
        let choices = self.choices(setting);
        let current = self.current(setting);
        let index = choices
            .iter()
            .position(|choice| Some(choice) == current.as_ref());
        let items = choices.iter().map(|choice| self.label(choice)).collect();
        let models = matches!(
            setting,
            Setting::Model
                | Setting::Planner
                | Setting::Reviewer
                | Setting::Agents
                | Setting::Fallback
        );
        let details = (setting == Setting::Mode).then(|| Row::plain(MODE_APPLIES));
        self.picker = Picker::new("", items, index.unwrap_or(0))
            .map(|picker| {
                picker
                    .with_details(Row::plain(setting.label()), details.into_iter().collect())
                    .filtered(models.then_some("model"))
            })
            .map(|picker| Open::Picker(picker, Picking::Setting(setting)));
        if self.picker.is_none() {
            self.open_panel(setting);
        }
    }

    /// Saves the choice at `index` for `setting` and applies it as the
    /// panel says, then goes back to the panel; a failed save changes
    /// nothing and says why.
    pub(super) fn choose(&mut self, setting: Setting, index: usize) -> Option<Command> {
        let change = self.choices(setting).into_iter().nth(index)?;
        let saved = self.personal.as_ref()?.save(&change);
        self.open_panel(setting);
        self.saved(saved, &change)
    }

    /// Lists the themes `/theme` saves, the one in the file marked.
    pub(super) fn pick_theme(&mut self) {
        if let Some(Ok(values)) = self.personal.as_ref().map(|personal| personal.read()) {
            self.values = values;
        }
        let current = THEMES
            .iter()
            .position(|&theme| theme == self.values.theme)
            .unwrap_or(0);
        let items = THEMES.map(|theme| theme_name(theme).to_owned()).to_vec();
        self.picker = Picker::new("Theme:", items, current)
            .map(|picker| Open::Picker(picker.with_current(current), Picking::Theme));
    }

    /// Saves and applies the theme at `index`; without a configuration
    /// file it applies to this session alone.
    pub(super) fn choose_theme(&mut self, index: usize) -> Option<Command> {
        let change = Change::Theme(*THEMES.get(index)?);
        let saved = self
            .personal
            .as_ref()
            .map_or(Ok(()), |personal| personal.save(&change));
        if saved.is_ok() {
            self.values.theme = THEMES[index];
        }
        self.saved(saved, &change)
    }

    /// What `saved`, the save of `change`, does: the change takes effect,
    /// or why it wasn't saved is said.
    fn saved(&mut self, saved: Result<(), String>, change: &Change) -> Option<Command> {
        match saved {
            Ok(()) => self.take_effect(change),
            Err(error) => {
                self.transcript.notice(&[&format!("Not saved: {error}")]);
                None
            }
        }
    }

    /// What a saved `change` does to this session.
    fn take_effect(&mut self, change: &Change) -> Option<Command> {
        let set = |role, model: &Option<ModelRef>| {
            let model = model.clone();
            Some(Command::SetRole { role, model })
        };
        match *change {
            Change::Effort(effort) => Some(Command::SetEffort(effort)),
            Change::Planner(ref model) => set(ModelRole::Planner, model),
            Change::Reviewer(ref model) => set(ModelRole::Reviewer, model),
            Change::Agents(ref model) => set(ModelRole::Agents, model),
            Change::Fallback(ref model) => set(ModelRole::Fallback, model),
            Change::Output(view) => {
                self.transcript.set_view(view);
                None
            }
            Change::Network(network) => Some(Command::SetNetwork(network)),
            Change::Screen(screen) => {
                self.screen = screen;
                None
            }
            Change::Usage(usage) => {
                self.status.usage = usage;
                None
            }
            Change::Theme(chosen) => {
                theme::switch(chosen);
                None
            }
            Change::Model(_) | Change::Mode(_) | Change::MaxAgents(_) => None,
        }
    }

    /// What `setting` can be set to; effort's levels only for a session
    /// model that reasons.
    fn choices(&self, setting: Setting) -> Vec<Change> {
        let models = || self.models.iter().cloned();
        let roles = || iter::once(None).chain(models().map(Some));
        match setting {
            Setting::Model => models().map(Change::Model).collect(),
            Setting::Mode => MODES.map(Change::Mode).to_vec(),
            Setting::Effort => {
                let reasons = self.model_reasons();
                let levels = EFFORTS.into_iter().filter(|_| reasons).map(Some);
                iter::once(None).chain(levels).map(Change::Effort).collect()
            }
            Setting::Output => VIEWS.map(Change::Output).to_vec(),
            Setting::Planner => roles().map(Change::Planner).collect(),
            Setting::Reviewer => roles().map(Change::Reviewer).collect(),
            Setting::Agents => roles().map(Change::Agents).collect(),
            Setting::Fallback => roles().map(Change::Fallback).collect(),
            Setting::Network => [false, true].map(Change::Network).to_vec(),
            Setting::Screen => SCREENS.map(Change::Screen).to_vec(),
            Setting::Usage => USAGES.map(Change::Usage).to_vec(),
            Setting::Theme => THEMES.map(Change::Theme).to_vec(),
            Setting::MaxAgents => (1..=MOST_AGENTS)
                .filter_map(NonZeroUsize::new)
                .map(Change::MaxAgents)
                .collect(),
        }
    }

    /// `setting`'s value in the file, as the choice that would set it;
    /// `None` for a default model not yet chosen.
    fn current(&self, setting: Setting) -> Option<Change> {
        let values = &self.values;
        Some(match setting {
            Setting::Model => Change::Model(values.model.clone()?),
            Setting::Mode => {
                Change::Mode(values.mode.unwrap_or(ModeChoice::Mode(PermissionMode::Ask)))
            }
            Setting::Effort => Change::Effort(values.effort),
            Setting::Output => Change::Output(values.output),
            Setting::Planner => Change::Planner(values.planner.clone()),
            Setting::Reviewer => Change::Reviewer(values.reviewer.clone()),
            Setting::Agents => Change::Agents(values.agents.clone()),
            Setting::Fallback => Change::Fallback(values.fallback.clone()),
            Setting::Network => Change::Network(values.network),
            Setting::Screen => Change::Screen(values.screen),
            Setting::Usage => Change::Usage(values.usage),
            Setting::Theme => Change::Theme(values.theme),
            Setting::MaxAgents => Change::MaxAgents(values.max_agents),
        })
    }

    /// How `change` reads in the panel and its choices; a role without
    /// its key names what D79's order gives instead.
    fn label(&self, change: &Change) -> String {
        let model = |model: &ModelRef| self.redactor.redact(&model.to_string()).into_owned();
        match change {
            Change::Model(chosen)
            | Change::Planner(Some(chosen))
            | Change::Reviewer(Some(chosen))
            | Change::Agents(Some(chosen))
            | Change::Fallback(Some(chosen)) => model(chosen),
            Change::Reviewer(None) => match &self.values.agents {
                Some(agents) => format!("use fallback: agents model ({})", model(agents)),
                None => "use fallback: session model".to_owned(),
            },
            Change::Planner(None) | Change::Agents(None) => {
                "use fallback: session model".to_owned()
            }
            Change::Fallback(None) => "none".to_owned(),
            Change::Mode(ModeChoice::AutoWithoutSandbox) => NO_SANDBOX.to_owned(),
            Change::Mode(ModeChoice::Mode(mode)) => mode_name(*mode).to_owned(),
            Change::Effort(None) => "model default".to_owned(),
            Change::Effort(Some(effort)) => effort_name(*effort).to_owned(),
            Change::Output(view) => view_name(*view).to_owned(),
            Change::Network(true) => "on".to_owned(),
            Change::Network(false) => "off".to_owned(),
            Change::Screen(screen) => screen_name(*screen).to_owned(),
            Change::Usage(usage) => usage_name(*usage).to_owned(),
            Change::Theme(theme) => theme_name(*theme).to_owned(),
            Change::MaxAgents(count) => count.to_string(),
        }
    }
}

/// What the start found of a server, as `/mcp` lists it.
fn found(start: &McpStart) -> String {
    match start {
        McpStart::Started(1) => "started, 1 tool".to_owned(),
        McpStart::Started(tools) => format!("started, {tools} tools"),
        McpStart::NotHere => "not started here: its folders leave this one out".to_owned(),
        McpStart::Failed(why) => format!("didn't start: {why}"),
    }
}

#[cfg(test)]
mod tests;
