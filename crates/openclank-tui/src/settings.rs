//! What `/config`'s panel changes: your personal settings, read
//! from your configuration file and saved to it by the program, through
//! [`Personal`]; and the prompts you sent, kept for later sessions through
//! [`Prompts`].

use std::num::NonZeroUsize;

use openclank_core::frontend::View;
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::ModelRef;
use openclank_core::record::{Effort, PermissionMode};
use openclank_core::session::DEFAULT_MAX_AGENTS;

use crate::theme::Theme;

/// A line of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Model,
    Mode,
    Effort,
    Output,
    Planner,
    Reviewer,
    Agents,
    Fallback,
    Network,
    Screen,
    Theme,
    Usage,
    MaxAgents,
}

impl Setting {
    /// Every line, in the panel's order.
    pub const ALL: [Self; 13] = [
        Self::Model,
        Self::Mode,
        Self::Effort,
        Self::Output,
        Self::Planner,
        Self::Reviewer,
        Self::Agents,
        Self::Fallback,
        Self::Network,
        Self::Screen,
        Self::Theme,
        Self::Usage,
        Self::MaxAgents,
    ];

    /// The setting's name on its line.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Model => "Default model",
            Self::Mode => "Default mode",
            Self::Effort => "Effort",
            Self::Output => "Output",
            Self::Planner => "Planner",
            Self::Reviewer => "Reviewer",
            Self::Agents => "Agents",
            Self::Fallback => "Fallback model",
            Self::Network => "Sandbox network",
            Self::Screen => "Screen",
            Self::Theme => "Theme",
            Self::Usage => "Usage",
            Self::MaxAgents => "Agents at once",
        }
    }
}

/// The settings as your configuration file states them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    /// `None` until setup picks one.
    pub model: Option<ModelRef>,
    /// `None` for ask.
    pub mode: Option<ModeChoice>,
    /// `None` for the model's own default.
    pub effort: Option<Effort>,
    /// How much the interface shows, the file's `output`, or its older
    /// `view`.
    pub output: View,
    /// `None` for D79's fallback, as for the other roles.
    pub planner: Option<ModelRef>,
    pub reviewer: Option<ModelRef>,
    pub agents: Option<ModelRef>,
    /// `None` for no fallback.
    pub fallback: Option<ModelRef>,
    pub network: bool,
    pub screen: Screen,
    pub theme: Theme,
    /// What the status line shows of the session's use.
    pub usage: UsageShown,
    /// The most background agents that run at once.
    pub max_agents: NonZeroUsize,
}

impl Default for Values {
    fn default() -> Self {
        Self {
            model: None,
            mode: None,
            effort: None,
            output: View::default(),
            planner: None,
            reviewer: None,
            agents: None,
            fallback: None,
            network: false,
            screen: Screen::default(),
            theme: Theme::default(),
            usage: UsageShown::default(),
            max_agents: DEFAULT_MAX_AGENTS,
        }
    }
}

/// Where the interface draws: on the terminal's alternate screen,
/// scrolling the conversation itself, or under your shell's output,
/// leaving finished lines to the terminal's scrollback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Screen {
    #[default]
    Fullscreen,
    Scrollback,
}

/// What the status line shows of the session's use: what it cost, the
/// tokens it read and wrote, or both. A model on this computer shows its
/// tokens whatever this says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageShown {
    #[default]
    Cost,
    Tokens,
    Both,
}

/// A new value for one setting; `None` removes its key from the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Model(ModelRef),
    Mode(ModeChoice),
    Effort(Option<Effort>),
    Output(View),
    Planner(Option<ModelRef>),
    Reviewer(Option<ModelRef>),
    Agents(Option<ModelRef>),
    Fallback(Option<ModelRef>),
    Network(bool),
    Screen(Screen),
    Theme(Theme),
    Usage(UsageShown),
    MaxAgents(NonZeroUsize),
}

/// Your personal configuration file, which `/config` reads and saves.
pub trait Personal {
    /// The settings the file states now.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be read or parsed, naming it.
    fn read(&self) -> Result<Values, String>;

    /// Saves `change` to the file as it is now on disk, keeping the rest of
    /// it, comments included.
    ///
    /// # Errors
    ///
    /// Returns why the change wasn't saved, naming the file.
    fn save(&self, change: &Change) -> Result<(), String>;

    /// Changes the MCP servers in the file as `/mcp` followed by `words`
    /// asks, as `openclank mcp` would.
    ///
    /// # Errors
    ///
    /// Returns why nothing changed, quoting none of `words` but a server's
    /// name.
    fn change_servers(&self, words: &[String]) -> Result<ServersChanged, String>;
}

/// What `/mcp` changed in your configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServersChanged {
    /// With `allowed` when its tools were allowed too, as Context7's are,
    /// and a `note` to add, as where Context7's key goes without one.
    Added {
        name: String,
        allowed: bool,
        note: Option<&'static str>,
    },
    /// With `rule` when the rule that allowed its tools went too.
    Removed { name: String, rule: bool },
}

/// The prompts you sent, kept for later sessions in the same project.
pub trait Prompts {
    /// Keeps `text`, sent just now.
    ///
    /// # Errors
    ///
    /// Returns why it wasn't kept, naming the file.
    fn keep(&self, text: &str) -> Result<(), String>;
}

/// A mode as the configuration file spells it.
#[must_use]
pub const fn mode_name(mode: ModeChoice) -> &'static str {
    match mode {
        ModeChoice::Mode(PermissionMode::Read) => "read",
        ModeChoice::Mode(PermissionMode::Ask) => "ask",
        ModeChoice::Mode(PermissionMode::Allow) => "allow",
        ModeChoice::Mode(PermissionMode::Auto) => "auto",
        ModeChoice::AutoWithoutSandbox => "auto-no-sandbox",
    }
}

/// An effort level as the configuration file spells it.
#[must_use]
pub const fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Max => "max",
    }
}

/// A view as the configuration file spells it.
#[must_use]
pub const fn view_name(view: View) -> &'static str {
    match view {
        View::Minimal => "minimal",
        View::Normal => "normal",
        View::Verbose => "verbose",
    }
}

/// A screen as the configuration file spells it.
#[must_use]
pub const fn screen_name(screen: Screen) -> &'static str {
    match screen {
        Screen::Scrollback => "scrollback",
        Screen::Fullscreen => "fullscreen",
    }
}

/// What the status line shows, as the configuration file spells it.
#[must_use]
pub const fn usage_name(usage: UsageShown) -> &'static str {
    match usage {
        UsageShown::Cost => "cost",
        UsageShown::Tokens => "tokens",
        UsageShown::Both => "both",
    }
}

/// A theme as the configuration file spells it.
#[must_use]
pub const fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::Auto => "auto",
        Theme::Dark => "dark",
        Theme::Light => "light",
        Theme::Terminal => "terminal",
    }
}
