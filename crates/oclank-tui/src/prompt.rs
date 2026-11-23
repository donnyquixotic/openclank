//! The approval menu the keys answer while a prompt is open: yes, no, and
//! what else the prompt offers, "yes for this session" for edits and reads
//! outside the workspace, or "always" for a command, which shows the rules
//! it saves for editing before they are saved, or for a fetch, which saves
//! its host.

use std::path::Path;

use crate::mark::{self, Mark};
use crate::row::Row;
use crate::screen;
use oclank_core::frontend::{Command, PromptAnswer};
use oclank_core::permissions::Decision;
use oclank_core::permissions::{MAX_ALWAYS_RULES, Rule};
use oclank_core::record::{Op, SessionId};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};

/// What a prompt is about, which decides its heading and its third answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// An edit inside the workspace.
    Edit,
    /// A file tool reaching outside the workspace: a read may be allowed for
    /// the session, an edit only once.
    Outside { read: bool },
    /// A command, with the rules "always" saves, none when it is not
    /// offered, and whether it would run outside the sandbox.
    Command {
        always: Vec<String>,
        outside_sandbox: bool,
    },
    /// A fetch, with the host "always" saves; `None` when it is not offered.
    Fetch { host: Option<String> },
    /// An MCP server's tool, with the rule "always" saves; `None` when it is
    /// not offered.
    Tool { rule: Option<String> },
}

/// What one choice of the menu does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Answer(PromptAnswer),
    /// Opens the rules "always" saves for editing, or for a fetch saves its
    /// host.
    Always,
}

/// One open approval menu.
pub(crate) struct Prompt {
    op: Op,
    kind: Kind,
    /// The delegated agent that asks, with its session; `None` for the
    /// session's own prompt.
    agent: Option<(SessionId, String)>,
    /// What the call will do, as the approval shows it: shown when this
    /// question opens, and its first line in the heading.
    display: String,
    /// Choices in the order shown, each with its key and label.
    choices: Vec<(Choice, char, String)>,
    selected: usize,
    /// The rules being edited after "always", once chosen.
    editing: Option<Editing>,
}

/// The rules to save as the user edits them, separated by `;`.
struct Editing {
    text: String,
    /// A byte offset at a character boundary.
    cursor: usize,
    /// Why the last Enter saved nothing.
    problem: Option<String>,
}

impl Prompt {
    /// The menu for `op`.
    pub(crate) fn new(op: Op, kind: Kind) -> Self {
        let third = match &kind {
            Kind::Edit => Some((
                Choice::Answer(PromptAnswer::ForSession),
                "Yes, and allow edits for the rest of this session".to_owned(),
            )),
            Kind::Outside { read: true } => Some((
                Choice::Answer(PromptAnswer::ForSession),
                "Yes, and allow reads in this directory for the rest of this session".to_owned(),
            )),
            Kind::Command { always, .. } if !always.is_empty() => {
                let rules: Vec<String> = always.iter().map(|rule| format!("`{rule}`")).collect();
                Some((
                    Choice::Always,
                    format!("Yes, and don't ask again for {}", rules.join(", ")),
                ))
            }
            Kind::Fetch { host: Some(host) } => Some((
                Choice::Always,
                format!("Yes, and don't ask again for {host}"),
            )),
            Kind::Tool { rule: Some(rule) } => Some((
                Choice::Always,
                format!("Yes, and don't ask again for `{rule}`"),
            )),
            Kind::Outside { read: false }
            | Kind::Command { .. }
            | Kind::Fetch { host: None }
            | Kind::Tool { rule: None } => None,
        };
        let mut choices = vec![(Choice::Answer(PromptAnswer::Yes), 'y', "Yes".to_owned())];
        choices.extend(third.map(|(choice, label)| (choice, 'a', label)));
        choices.push((Choice::Answer(PromptAnswer::No), 'n', "No".to_owned()));
        Self {
            op,
            kind,
            agent: None,
            choices,
            selected: 0,
            editing: None,
            display: String::new(),
        }
    }

    /// The prompt as the agent `name`, in the session `session`, asks it.
    pub(crate) fn asked_by(self, session: SessionId, name: String) -> Self {
        Self {
            agent: Some((session, name)),
            ..self
        }
    }

    /// The prompt showing `display`, what the call will do, above its
    /// question.
    pub(crate) fn showing(self, display: &str) -> Self {
        Self {
            display: display.to_owned(),
            ..self
        }
    }

    /// What the call will do, as the approval shows it.
    pub(crate) fn display(&self) -> &str {
        &self.display
    }

    /// The session of the agent that asks; `None` for the session's own.
    pub(crate) fn agent_session(&self) -> Option<SessionId> {
        self.agent.as_ref().map(|(session, _)| *session)
    }

    /// Whether the rules "always" saves are being edited.
    pub(crate) const fn editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Inserts pasted text into the rules being edited, on one line.
    pub(crate) fn paste(&mut self, text: &str) {
        if let Some(editing) = &mut self.editing {
            for c in text.chars().filter(|c| !c.is_control()) {
                editing.edit(KeyCode::Char(c));
            }
        }
    }

    /// The operation the prompt asks about.
    pub(crate) const fn op(&self) -> Op {
        self.op
    }

    /// Handles one key: arrows move, Enter takes the selection, a letter
    /// takes its answer, and Esc answers no. While the rules are edited,
    /// keys edit them, Enter saves them and Esc goes back to the menu.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let session = self.agent_session();
        if let Some(editing) = &mut self.editing {
            return match key.code {
                KeyCode::Esc => {
                    self.editing = None;
                    None
                }
                KeyCode::Enter => editing.submit(session, self.op),
                code => {
                    editing.edit(code);
                    None
                }
            };
        }
        let choice = match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.choices.len() - 1);
                return None;
            }
            KeyCode::Enter => self.choices[self.selected].0,
            KeyCode::Esc => Choice::Answer(PromptAnswer::No),
            KeyCode::Char(typed) => {
                self.choices
                    .iter()
                    .find(|(_, code, _)| *code == typed.to_ascii_lowercase())?
                    .0
            }
            _ => return None,
        };
        match choice {
            Choice::Answer(answer) => Some(Command::Answer {
                session: self.agent_session(),
                op: self.op,
                answer,
            }),
            Choice::Always => match &self.kind {
                Kind::Command { always, .. } => {
                    let text = always.join("; ");
                    self.editing = Some(Editing {
                        cursor: text.len(),
                        text,
                        problem: None,
                    });
                    None
                }
                Kind::Fetch { host: Some(host) } => Some(Command::AnswerAlways {
                    session: self.agent_session(),
                    op: self.op,
                    rules: host.clone(),
                }),
                Kind::Tool { rule: Some(rule) } => Some(Command::AnswerAlways {
                    session: self.agent_session(),
                    op: self.op,
                    rules: rule.clone(),
                }),
                Kind::Edit
                | Kind::Outside { .. }
                | Kind::Fetch { host: None }
                | Kind::Tool { rule: None } => None,
            },
        }
    }

    /// The heading, naming who asks and repeating the display's first
    /// line, cut to `width` cells, then the answers with the selected one
    /// marked; or the rules being edited.
    pub(crate) fn rows(&self, width: u16) -> Vec<Row> {
        if let Some(editing) = &self.editing {
            return editing.rows();
        }
        let (heading, wants) = match self.kind {
            Kind::Edit | Kind::Outside { read: false } => ("Make this change?", "make this change"),
            Kind::Outside { read: true } => {
                ("Read outside the workspace?", "read outside the workspace")
            }
            Kind::Command {
                outside_sandbox: true,
                ..
            } => ("Run outside the sandbox?", "run this outside the sandbox"),
            Kind::Command { .. } => ("Run this command?", "run this command"),
            Kind::Fetch { .. } => ("Fetch this page?", "fetch this page"),
            Kind::Tool { .. } => ("Use this tool?", "use this tool"),
        };
        let first = self.display.lines().next().unwrap_or_default();
        let heading = match &self.agent {
            Some((_, name)) => format!("{name} wants to {wants}: {first}"),
            None => format!("{heading} {first}"),
        };
        let needs_you = format!("{} needs you", Mark::NeedsYou.glyph());
        let separator = mark::separator();
        let mut first = Row::default();
        first.push(&needs_you, Mark::NeedsYou.style());
        first.push(separator, Style::new());
        let room = width.saturating_sub(screen::width(&needs_you) + screen::width(separator));
        first.push(&cut(heading.trim_end(), room), Style::new());
        let mut rows = vec![first];
        if let Some((_, name)) = &self.agent {
            rows.push(Row::plain(&format!("o opens {name}'s thread")));
        }
        for (index, (_, key, text)) in self.choices.iter().enumerate() {
            let mut row = Row::default();
            if index == self.selected {
                row.push(
                    &format!("{}{text} ({key})", mark::selector()),
                    Style::new().add_modifier(Modifier::BOLD),
                );
            } else {
                row.push(&format!("  {text} ({key})"), Style::new());
            }
            rows.push(row);
        }
        rows
    }
}

/// `text` as drawn, in at most `width` cells, ending in an ellipsis when
/// cut.
fn cut(text: &str, width: u16) -> String {
    let text = crate::row::sanitize(text);
    let whole = screen::fitting_prefix(&text, width);
    if whole.len() == text.len() {
        return whole.to_owned();
    }
    let ellipsis = mark::ellipsis();
    let room = width.saturating_sub(screen::width(ellipsis));
    format!("{}{ellipsis}", screen::fitting_prefix(&text, room))
}

impl Editing {
    /// Saves the rules when they read as rules, and otherwise says why not.
    fn submit(&mut self, session: Option<SessionId>, op: Op) -> Option<Command> {
        match Rule::parse_list(Decision::Allow, &self.text, Path::new("")) {
            Ok(rules) if rules.len() <= MAX_ALWAYS_RULES => Some(Command::AnswerAlways {
                session,
                op,
                rules: self.text.clone(),
            }),
            Ok(_) => {
                self.problem = Some(format!("At most {MAX_ALWAYS_RULES} rules."));
                None
            }
            Err(error) => {
                self.problem = Some(format!("Not saved: {error}."));
                None
            }
        }
    }

    /// Types, deletes or moves the cursor.
    fn edit(&mut self, code: KeyCode) {
        let before = self.text[..self.cursor]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8);
        let after = self.text[self.cursor..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        match code {
            KeyCode::Char(c) => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            KeyCode::Backspace if before > 0 => {
                self.cursor -= before;
                self.text.remove(self.cursor);
            }
            KeyCode::Delete if after > 0 => {
                self.text.remove(self.cursor);
            }
            KeyCode::Left => self.cursor -= before,
            KeyCode::Right => self.cursor += after,
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            _ => {}
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut line = Row::default();
        line.push(mark::selector(), Style::new());
        line.push(&self.text[..self.cursor], Style::new());
        line.push("▏", Style::new().add_modifier(Modifier::BOLD));
        line.push(&self.text[self.cursor..], Style::new());
        let mut rows = vec![
            Row::plain("Save these rules? Separate them with ;. Enter saves, Esc goes back."),
            line,
        ];
        rows.extend(self.problem.as_deref().map(Row::plain));
        rows
    }
}

#[cfg(test)]
mod tests {
    use oclank_core::record::Seq;
    use ratatui::crossterm::event::KeyModifiers;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn command(prompt: &mut Prompt, code: KeyCode) -> Option<Command> {
        prompt.key(key(code))
    }

    fn answer(prompt: &mut Prompt, code: KeyCode) -> Option<PromptAnswer> {
        match prompt.key(key(code)) {
            Some(Command::Answer {
                session: None,
                op,
                answer,
            }) => {
                assert_eq!(op, Seq(7));
                Some(answer)
            }
            Some(other) => panic!("{other:?}"),
            None => None,
        }
    }

    fn labels(prompt: &Prompt) -> Vec<String> {
        prompt.rows(80).iter().map(Row::text).collect()
    }

    #[test]
    fn a_heading_is_cut_to_the_width_in_cells_with_wide_characters_and_tabs() {
        let wide = Prompt::new(Seq(7), Kind::Edit).showing(&format!("touch {}", "字".repeat(20)));
        let heading = wide.rows(40)[0].text();
        assert!(heading.ends_with('…'), "{heading}");
        assert!(screen::fitting_prefix(&heading, 40) == heading, "{heading}");
        let tabbed = Prompt::new(Seq(7), Kind::Edit).showing("printf 'a\tb'");
        let heading = tabbed.rows(80)[0].text();
        assert!(!heading.contains('\t'), "{heading}");
        assert!(!heading.ends_with('…'), "{heading}");
    }

    #[test]
    fn each_key_takes_its_answer() {
        for (code, expected) in [
            (KeyCode::Char('y'), PromptAnswer::Yes),
            (KeyCode::Char('A'), PromptAnswer::ForSession),
            (KeyCode::Char('n'), PromptAnswer::No),
            (KeyCode::Esc, PromptAnswer::No),
            (KeyCode::Enter, PromptAnswer::Yes),
        ] {
            assert_eq!(
                answer(&mut Prompt::new(Seq(7), Kind::Edit), code),
                Some(expected)
            );
        }
        assert_eq!(
            answer(&mut Prompt::new(Seq(7), Kind::Edit), KeyCode::Char('x')),
            None
        );
    }

    #[test]
    fn the_arrows_move_the_selection_enter_takes() {
        let mut prompt = Prompt::new(Seq(7), Kind::Edit);
        assert_eq!(answer(&mut prompt, KeyCode::Up), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert!(labels(&prompt)[2].starts_with("❯ Yes, and allow edits"));
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
    }

    #[test]
    fn outside_reads_offer_the_directory_for_the_session_and_outside_edits_do_not() {
        let mut read = Prompt::new(Seq(7), Kind::Outside { read: true });
        let rows = labels(&read);
        assert_eq!(rows[0], "● needs you · Read outside the workspace?");
        assert!(
            rows[2].contains("allow reads in this directory"),
            "{rows:?}"
        );
        assert_eq!(
            answer(&mut read, KeyCode::Char('a')),
            Some(PromptAnswer::ForSession)
        );
        let mut edit = Prompt::new(Seq(7), Kind::Outside { read: false });
        assert_eq!(labels(&edit).len(), 3);
        assert_eq!(answer(&mut edit, KeyCode::Char('a')), None);
    }

    #[test]
    fn always_opens_the_rules_for_editing_and_enter_saves_them() {
        let always = vec!["npm run".to_owned()];
        let mut prompt = Prompt::new(
            Seq(7),
            Kind::Command {
                always,
                outside_sandbox: false,
            },
        );
        assert_eq!(command(&mut prompt, KeyCode::Char('a')), None);
        assert_eq!(labels(&prompt)[1], "❯ npm run▏");
        for c in " build".chars() {
            assert_eq!(command(&mut prompt, KeyCode::Char(c)), None);
        }
        assert_eq!(
            command(&mut prompt, KeyCode::Enter),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "npm run build".to_owned()
            })
        );
    }

    #[test]
    fn an_edit_that_is_not_a_rule_is_explained_and_esc_goes_back() {
        let always = vec!["make".to_owned()];
        let mut prompt = Prompt::new(
            Seq(7),
            Kind::Command {
                always,
                outside_sandbox: false,
            },
        );
        command(&mut prompt, KeyCode::Char('a'));
        for code in [
            KeyCode::Home,
            KeyCode::Delete,
            KeyCode::Delete,
            KeyCode::Right,
        ] {
            command(&mut prompt, code);
        }
        assert_eq!(labels(&prompt)[1], "❯ k▏e");
        command(&mut prompt, KeyCode::End);
        for c in " > out".chars() {
            command(&mut prompt, KeyCode::Char(c));
        }
        assert_eq!(command(&mut prompt, KeyCode::Enter), None);
        assert!(labels(&prompt)[2].starts_with("Not saved: a rule is a command prefix"));
        assert_eq!(command(&mut prompt, KeyCode::Esc), None);
        assert_eq!(labels(&prompt)[0], "● needs you · Run this command?");
        assert_eq!(
            answer(&mut prompt, KeyCode::Char('n')),
            Some(PromptAnswer::No)
        );
    }

    #[test]
    fn a_fetch_offers_always_for_its_host_and_saves_it_at_once() {
        let host = Some("example.com".to_owned());
        let mut prompt = Prompt::new(Seq(7), Kind::Fetch { host });
        assert_eq!(
            labels(&prompt),
            [
                "● needs you · Fetch this page?",
                "❯ Yes (y)",
                "  Yes, and don't ask again for example.com (a)",
                "  No (n)",
            ]
        );
        assert_eq!(
            command(&mut prompt, KeyCode::Char('a')),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(7),
                rules: "example.com".to_owned(),
            })
        );
        let plain = Prompt::new(Seq(7), Kind::Fetch { host: None });
        assert_eq!(labels(&plain).len(), 3);
    }

    #[test]
    fn a_command_offers_always_naming_the_rules_it_saves() {
        let always = vec!["cargo build".to_owned(), "npm test".to_owned()];
        let mut prompt = Prompt::new(
            Seq(7),
            Kind::Command {
                always,
                outside_sandbox: false,
            },
        );
        assert_eq!(
            labels(&prompt),
            [
                "● needs you · Run this command?",
                "❯ Yes (y)",
                "  Yes, and don't ask again for `cargo build`, `npm test` (a)",
                "  No (n)",
            ]
        );
        assert_eq!(command(&mut prompt, KeyCode::Char('a')), None);
        assert!(labels(&prompt)[0].starts_with("Save these rules?"));
        let mut plain = Prompt::new(
            Seq(7),
            Kind::Command {
                always: Vec::new(),
                outside_sandbox: false,
            },
        );
        assert_eq!(labels(&plain).len(), 3);
        assert_eq!(answer(&mut plain, KeyCode::Char('a')), None);
    }

    #[test]
    fn a_command_to_run_outside_the_sandbox_says_so() {
        let prompt = Prompt::new(
            Seq(7),
            Kind::Command {
                always: Vec::new(),
                outside_sandbox: true,
            },
        );
        assert_eq!(labels(&prompt)[0], "● needs you · Run outside the sandbox?");
    }
}
