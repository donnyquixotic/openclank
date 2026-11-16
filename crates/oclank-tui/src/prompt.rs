//! The approval menu the keys answer while a prompt is open: yes, no, and
//! what else the prompt offers, "yes for this session" for edits and reads
//! outside the workspace, or "always" for a command, naming the rules it
//! saves.

use crate::row::Row;
use oclank_core::frontend::{Command, PromptAnswer};
use oclank_core::record::Op;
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
    /// A command, with the rules "always" saves; none when it is not
    /// offered.
    Command { always: Vec<String> },
}

/// One open approval menu.
pub(crate) struct Prompt {
    op: Op,
    kind: Kind,
    /// Answers in the order shown, each with its key and label.
    choices: Vec<(PromptAnswer, char, String)>,
    selected: usize,
}

impl Prompt {
    /// The menu for `op`.
    pub(crate) fn new(op: Op, kind: Kind) -> Self {
        let third = match &kind {
            Kind::Edit => Some((
                PromptAnswer::ForSession,
                "Yes, and allow edits for the rest of this session".to_owned(),
            )),
            Kind::Outside { read: true } => Some((
                PromptAnswer::ForSession,
                "Yes, and allow reads in this directory for the rest of this session".to_owned(),
            )),
            Kind::Command { always } if !always.is_empty() => {
                let rules: Vec<String> = always.iter().map(|rule| format!("`{rule}`")).collect();
                Some((
                    PromptAnswer::Always,
                    format!("Yes, and don't ask again for {}", rules.join(", ")),
                ))
            }
            Kind::Outside { read: false } | Kind::Command { .. } => None,
        };
        let mut choices = vec![(PromptAnswer::Yes, 'y', "Yes".to_owned())];
        choices.extend(third.map(|(answer, label)| (answer, 'a', label)));
        choices.push((PromptAnswer::No, 'n', "No".to_owned()));
        Self {
            op,
            kind,
            choices,
            selected: 0,
        }
    }

    /// The operation the prompt asks about.
    pub(crate) const fn op(&self) -> Op {
        self.op
    }

    /// Handles one key: arrows move, Enter takes the selection, a letter
    /// takes its answer, and Esc answers no.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let answer = match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.choices.len() - 1);
                return None;
            }
            KeyCode::Enter => self.choices[self.selected].0,
            KeyCode::Esc => PromptAnswer::No,
            KeyCode::Char(typed) => {
                self.choices
                    .iter()
                    .find(|(_, code, _)| *code == typed.to_ascii_lowercase())?
                    .0
            }
            _ => return None,
        };
        Some(Command::Answer {
            op: self.op,
            answer,
        })
    }

    /// The heading and the answers, the selected one marked.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let heading = match self.kind {
            Kind::Edit | Kind::Outside { read: false } => "Make this change?",
            Kind::Outside { read: true } => "Read outside the workspace?",
            Kind::Command { .. } => "Run this command?",
        };
        let mut rows = vec![Row::plain(heading)];
        for (index, (_, key, text)) in self.choices.iter().enumerate() {
            let mut row = Row::default();
            if index == self.selected {
                row.push(
                    &format!("› {text} ({key})"),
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

#[cfg(test)]
mod tests {
    use oclank_core::record::Seq;
    use ratatui::crossterm::event::KeyModifiers;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn answer(prompt: &mut Prompt, code: KeyCode) -> Option<PromptAnswer> {
        match prompt.key(key(code)) {
            Some(Command::Answer { op, answer }) => {
                assert_eq!(op, Seq(7));
                Some(answer)
            }
            Some(other) => panic!("{other:?}"),
            None => None,
        }
    }

    fn labels(prompt: &Prompt) -> Vec<String> {
        prompt.rows().iter().map(Row::text).collect()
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
        assert!(labels(&prompt)[2].starts_with("› Yes, and allow edits"));
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
    }

    #[test]
    fn outside_reads_offer_the_directory_for_the_session_and_outside_edits_do_not() {
        let mut read = Prompt::new(Seq(7), Kind::Outside { read: true });
        let rows = labels(&read);
        assert_eq!(rows[0], "Read outside the workspace?");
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
    fn a_command_offers_always_naming_the_rules_it_saves() {
        let always = vec!["cargo build".to_owned(), "npm test".to_owned()];
        let mut prompt = Prompt::new(Seq(7), Kind::Command { always });
        assert_eq!(
            labels(&prompt),
            [
                "Run this command?",
                "› Yes (y)",
                "  Yes, and don't ask again for `cargo build`, `npm test` (a)",
                "  No (n)",
            ]
        );
        assert_eq!(
            answer(&mut prompt, KeyCode::Char('a')),
            Some(PromptAnswer::Always)
        );
        let mut plain = Prompt::new(Seq(7), Kind::Command { always: Vec::new() });
        assert_eq!(labels(&plain).len(), 3);
        assert_eq!(answer(&mut plain, KeyCode::Char('a')), None);
    }
}
