//! `/permissions`' panel: the mode, every rule with where it came from, any
//! problem reading them, and what each autonomy switch adds and risks. It
//! shows while the list that turns a switch on or off is open, and leaves
//! nothing behind when it closes; turning a switch leaves one line.

use std::iter;

use openclank_core::frontend::{Command, Permissions};
use openclank_core::permissions::{Autonomy, Decision};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{App, Open, Picking};
use crate::command::PERMISSIONS_USAGE;
use crate::picker::Picker;
use crate::row::Row;
use crate::status::mode_name;
use crate::theme::{self, Role};

/// The docs' page that explains the rules and each switch in full.
const PAGE: &str = "https://openclank.ai/docs/permissions";

/// How far an explanation is indented under its rule or switch.
const INDENT: &str = "       ";

impl App {
    /// Opens the panel for `permissions`, with the list that turns a switch
    /// on or off when the program can keep them, after one line naming the
    /// switch just asked to turn, once the panel shows it turned.
    pub(super) fn open_permissions(&mut self, permissions: &Permissions) {
        if let Some((switch, on)) = self.turned.take()
            && permissions.switches.contains(&(switch, on))
        {
            let state = if on { "on" } else { "off" };
            self.transcript
                .notice(&[format!("Turned {state}: {}", switch.label())]);
        }
        let heading = heading("Permissions", &format!("in full at {PAGE}"));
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
                        picker.with_details(heading, panel),
                        Picking::Autonomy(switches),
                    )
                })
            }
            Err(_) => Some(Open::Picker(
                Picker::text(heading, panel),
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
        self.turned = Some((switch, !on));
        Some(Command::SetAutonomy { switch, on: !on })
    }
}

/// The panel's rows: the mode and how to switch it, the rules, the
/// problems, then the switches.
fn panel(permissions: &Permissions) -> Vec<Row> {
    let mut mode = Row::default();
    mode.push("Mode  ", bold());
    mode.push(mode_name(permissions.mode), accent());
    mode.push(&format!("  {PERMISSIONS_USAGE}"), dim());
    let mut rows = vec![mode, heading("Rules", "")];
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
    rows.extend(permissions.problems.iter().map(|problem| {
        let mut row = indented();
        row.push(&format!("  ! {problem}"), theme::style(Role::Failed));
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
