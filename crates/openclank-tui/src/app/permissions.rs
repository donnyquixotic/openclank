//! `/permissions`' panel, in two tabs. Modes lists each mode with what it
//! does, and picks one. Rules lists every rule with where it came from,
//! any problem reading them, and what each autonomy switch adds and risks,
//! and turns a switch on or off. The panel leaves nothing behind when it
//! closes; picking a mode, turning a switch, and `/permissions add` or
//! `remove` each leave one line, and what is wrong with a rules file.

use std::iter;

use openclank_core::frontend::{Command, Permissions};
use openclank_core::permissions::{Autonomy, Decision};
use openclank_core::record::PermissionMode;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{App, Open, Picking, SandboxCheck};
use crate::command::{PERMISSIONS_USAGE, PermissionCommand};
use crate::picker::Picker;
use crate::row::Row;
use crate::status::mode_name;
use crate::theme::{self, Role};

/// The docs' page that explains the modes, the rules and each switch in
/// full.
const PAGE: &str = "https://openclank.ai/docs/permissions";

/// How far an explanation is indented under its rule or switch.
const INDENT: &str = "       ";

/// The panel's tabs.
const TABS: [&str; 2] = ["Modes", "Rules"];

/// What no mode changes.
const EVERY_MODE: &str = "Every mode asks before a push, an unlisted site, an MCP tool without a rule and a file outside the workspace. Deny rules always refuse.";

/// What auto does without the sandbox.
const AS_YOU: &str = "Edits the workspace and runs commands as you, unasked";

/// What `mode` does; auto's line is for auto in the sandbox.
const fn does(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Read => "Refuses edits; read-only commands run, others ask",
        PermissionMode::Ask => "Asks before each edit and each command that isn't read-only",
        PermissionMode::Allow => "Edits the workspace without asking; most commands still ask",
        PermissionMode::Auto => "Edits and runs commands in the sandbox unasked; asks to leave it",
    }
}

/// What a row of the Modes tab, or Shift+Tab, switches to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeChoice {
    Mode(PermissionMode),
    /// Auto, with the sandbox off.
    WithoutSandbox,
}

/// What the keys and `/permissions` asked of the engine, until its answer
/// says it's done.
#[derive(Default)]
pub(super) struct Asked {
    /// What Shift+Tab just asked for, until the next mode is recorded.
    cycled_to: Option<ModeChoice>,
    /// Shift+Tab was refused auto even without the sandbox, as in your home
    /// directory, so it goes on to ask.
    no_auto: bool,
    /// The autonomy switch just asked to turn and how, until
    /// `/permissions`' panel opens again.
    turned: Option<(Autonomy, bool)>,
    /// What `/permissions add` or `remove` did, said once the engine shows
    /// the rules it changed; a refusal clears it.
    rule_changed: Option<String>,
}

impl Asked {
    /// Whether `mode`, just recorded, is the one Shift+Tab asked for.
    pub(super) fn mode_cycled(&mut self, mode: PermissionMode) -> bool {
        self.cycled_to.take().is_some_and(|asked| match asked {
            ModeChoice::Mode(asked) => asked == mode,
            ModeChoice::WithoutSandbox => mode == PermissionMode::Auto,
        })
    }

    pub(super) fn mode_refused(&mut self) {
        self.no_auto |= self.cycled_to.take() == Some(ModeChoice::WithoutSandbox);
    }

    pub(super) fn rules_refused(&mut self) {
        self.rule_changed = None;
    }

    /// The line for the switch asked to turn, once `permissions` shows it
    /// turned.
    fn switch_turned(&mut self, permissions: &Permissions) -> Option<String> {
        let (switch, on) = self
            .turned
            .take()
            .filter(|turned| permissions.switches.contains(turned))?;
        let state = if on { "on" } else { "off" };
        Some(format!("Turned {state}: {}", switch.label()))
    }
}

impl App {
    /// What `/permissions` with `asked` does: opens the panel, switches
    /// the mode, adds or removes an allow rule, or says how it is used.
    pub(super) fn permissions_command(&mut self, asked: PermissionCommand) -> Option<Command> {
        match asked {
            PermissionCommand::Show => {
                self.open_modes();
                None
            }
            PermissionCommand::Switch(mode) => Some(Command::SetMode(mode)),
            PermissionCommand::AutoWithoutSandbox => Some(Command::AutoWithoutSandbox),
            PermissionCommand::Add(rule) => {
                self.asked.rule_changed = Some(format!("Added allow rule: {rule}"));
                Some(Command::AddAllowRule(rule))
            }
            PermissionCommand::Remove(rule) => {
                self.asked.rule_changed = Some(format!("Removed allow rule: {rule}"));
                Some(Command::RemoveAllowRule(rule))
            }
            PermissionCommand::Usage(words) => {
                self.transcript.notice(&[format!(
                    "`/permissions {words}` isn't one of its forms. {PERMISSIONS_USAGE}"
                )]);
                None
            }
        }
    }

    /// Opens the Modes tab, the cursor on the mode in force. Auto shows
    /// why it can't be had once a switch to it was refused, and the
    /// selection passes over it; while the sandbox is on, a last row runs
    /// auto without it.
    pub(super) fn open_modes(&mut self) {
        let choices = self.mode_choices();
        let at = |wanted| choices.iter().position(|(choice, _)| *choice == wanted);
        let current = self
            .status
            .mode()
            .and_then(|mode| at(ModeChoice::Mode(mode)));
        let auto = at(ModeChoice::Mode(PermissionMode::Auto));
        let disabled = auto.filter(|_| self.auto_unavailable());
        let items = choices.into_iter().map(|(_, line)| line).collect();
        let details = vec![docs_row(), Row::plain(EVERY_MODE)];
        self.picker = Picker::new("", items, 0).map(|picker| {
            let picker = match current {
                Some(current) => picker.with_current(current),
                None => picker,
            };
            let picker = picker.with_details(Row::default(), details);
            Open::Picker(
                picker.with_disabled(disabled).tabbed(&TABS, 0),
                Picking::Modes,
            )
        });
    }

    /// The Modes tab's rows, each with the line it shows.
    fn mode_choices(&self) -> Vec<(ModeChoice, String)> {
        use PermissionMode::{Allow, Ask, Auto, Read};
        let off = self.sandbox_off();
        let modes = [Read, Ask, Allow, Auto].map(|mode| {
            let does = match (&self.sandbox, mode) {
                (_, Auto) if off => AS_YOU,
                (SandboxCheck::Unavailable(why), Auto) => first_sentence(why),
                _ => does(mode),
            };
            let line = format!("{:<7}{does}", mode_name(mode));
            (ModeChoice::Mode(mode), line)
        });
        let without = (
            ModeChoice::WithoutSandbox,
            format!("auto (no sandbox)  {AS_YOU}"),
        );
        modes.into_iter().chain((!off).then_some(without)).collect()
    }

    /// Whether a switch to auto was refused since the last one taken,
    /// while the sandbox is on.
    pub(super) fn auto_unavailable(&self) -> bool {
        !self.sandbox_off() && matches!(self.sandbox, SandboxCheck::Unavailable(_))
    }

    /// What picking the Modes tab's row at `index` asks; the mode in force
    /// asks nothing.
    pub(super) fn pick_mode(&self, index: usize) -> Option<Command> {
        match self.mode_choices().get(index)?.0 {
            ModeChoice::Mode(mode) if Some(mode) == self.status.mode() => None,
            ModeChoice::Mode(mode) => Some(Command::SetMode(mode)),
            ModeChoice::WithoutSandbox => Some(Command::AutoWithoutSandbox),
        }
    }

    /// Shift+Tab: switches to ask, allow, read, auto and auto without the
    /// sandbox in turn, past either auto once it was refused. Only the last
    /// has the sandbox off: every other step turns it back on.
    pub(super) fn cycle_mode(&mut self) -> Option<Command> {
        use PermissionMode::{Allow, Ask, Auto, Read};
        let off = self.sandbox_off();
        let next = match self.status.mode()? {
            Ask => ModeChoice::Mode(Allow),
            Allow => ModeChoice::Mode(Read),
            Read if !matches!(self.sandbox, SandboxCheck::Unavailable(_)) => ModeChoice::Mode(Auto),
            Auto if off => ModeChoice::Mode(Ask),
            Read | Auto if self.asked.no_auto => ModeChoice::Mode(Ask),
            Read | Auto => ModeChoice::WithoutSandbox,
        };
        self.asked.cycled_to = Some(next);
        Some(match next {
            ModeChoice::Mode(mode) if off => Command::SetModeInSandbox(mode),
            ModeChoice::Mode(mode) => Command::SetMode(mode),
            ModeChoice::WithoutSandbox => Command::AutoWithoutSandbox,
        })
    }

    /// Opens the Rules tab for `permissions`, with the list that turns a
    /// switch on or off when the program can keep them, after one line
    /// naming the switch just asked to turn, once the panel shows it
    /// turned. The rules shown after `/permissions add` or `remove` leave
    /// its line instead.
    pub(super) fn open_permissions(&mut self, permissions: &Permissions) {
        if let Some(said) = self.asked.rule_changed.take() {
            let lines: Vec<String> = iter::once(said).chain(broken(permissions)).collect();
            self.transcript.notice(&lines);
            return;
        }
        if let Some(said) = self.asked.switch_turned(permissions) {
            self.transcript.notice(&[said]);
        }
        let panel = panel(permissions);
        self.picker = match <[(Autonomy, bool); 3]>::try_from(permissions.switches.as_slice()) {
            Ok(switches) => {
                // It opens on a choice that changes nothing, so Enter
                // pressed at once turns nothing on.
                let choices = iter::once("Keep as it is".to_owned())
                    .chain(switches.iter().map(|(switch, on)| {
                        let turn = if *on { "Turn off" } else { "Turn on" };
                        format!("{turn}: {}", switch.label())
                    }))
                    .collect();
                Picker::new("", choices, 0).map(|picker| {
                    Open::Picker(
                        picker.with_details(Row::default(), panel).tabbed(&TABS, 1),
                        Picking::Autonomy(switches),
                    )
                })
            }
            Err(_) => Some(Open::Picker(
                Picker::text(Row::default(), panel).tabbed(&TABS, 1),
                Picking::Permissions,
            )),
        };
    }

    /// What picking `index` in the list of `switches` asks: the first
    /// choice keeps every switch as it is.
    pub(super) fn turn(
        &mut self,
        switches: [(Autonomy, bool); 3],
        index: usize,
    ) -> Option<Command> {
        let &(switch, on) = switches.get(index.checked_sub(1)?)?;
        self.asked.turned = Some((switch, !on));
        Some(Command::SetAutonomy { switch, on: !on })
    }
}

/// `text` up to the end of its first sentence.
fn first_sentence(text: &str) -> &str {
    text.split_once(". ").map_or(text, |(first, _)| first)
}

/// Where the docs say it all in full.
fn docs_row() -> Row {
    let mut row = Row::default();
    row.push(&format!("In full at {PAGE}"), dim());
    row
}

/// A line for each rules file in `permissions` that can't be read.
fn broken(permissions: &Permissions) -> impl Iterator<Item = String> {
    let problems = permissions.problems.iter();
    problems.map(|problem| format!("! {problem}; using the rules read before it broke"))
}

/// The Rules tab's rows: where the docs say it in full, the rules, the
/// problems, then the switches.
fn panel(permissions: &Permissions) -> Vec<Row> {
    let mut rows = vec![
        docs_row(),
        heading(
            "Rules",
            "in auto, allow rules let commands leave the sandbox",
        ),
    ];
    rows.extend(permissions.rules.iter().map(|rule| {
        let decision = match rule.decision {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        };
        let mut row = indented();
        row.push(&format!("  {decision:<5}  "), Style::new());
        row.push(&rule.rule, accent());
        row.push(
            &format!("  {}", rule.source.as_deref().unwrap_or("built in")),
            dim(),
        );
        row
    }));
    let mut hint = indented();
    hint.push(
        "  /permissions add <words> adds an allow rule; remove <words> takes one out",
        dim(),
    );
    rows.push(hint);
    rows.extend(broken(permissions).map(|line| {
        let mut row = indented();
        row.push(&format!("  {line}"), theme::style(Role::Failed));
        row
    }));
    if !permissions.switches.is_empty() {
        // A rule doesn't record who wrote it, so turning a switch off takes
        // out a rule of yours that reads the same.
        rows.push(heading(
            "Autonomy",
            "off by default; turning one off removes its rules, yours too",
        ));
    }
    for &(switch, on) in &permissions.switches {
        let quoted = |items: &[&str]| {
            items
                .iter()
                .map(|item| format!("`{item}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let adds: Vec<String> = [("allows", switch.allow()), ("fetches", switch.fetch())]
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(verb, items)| format!("{verb} {}", quoted(items)))
            .collect();
        let mut row = indented();
        row.push(if on { "  on   " } else { "  off  " }, Style::new());
        row.push(switch.label(), accent());
        row.push(&format!(": {}", adds.join("; ")), dim());
        rows.push(row);
        let mut warning = indented();
        warning.push(&format!("{INDENT}{}", switch.warning()), dim());
        rows.push(warning);
    }
    rows
}

/// A row whose wrapped lines start under its text.
fn indented() -> Row {
    Row::new(Vec::new(), vec![Span::raw(INDENT)])
}

/// `name` in bold, then `note` dim.
fn heading(name: &str, note: &str) -> Row {
    let mut row = Row::default();
    row.push(name, bold());
    if !note.is_empty() {
        row.push(&format!("  {note}"), dim());
    }
    row
}

const fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

fn accent() -> Style {
    theme::style(Role::Accent)
}

fn dim() -> Style {
    theme::style(Role::Dim)
}
