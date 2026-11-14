//! Approval menus bind answer keys to the tool operation whose preview the transcript shows.
//! Commands offer No until their complete display renders successfully; edits also support
//! a session mode change when the policy cap permits it. Enter takes the selected answer,
//! the letter shortcuts take theirs, and Esc denies.

use oclank_core::frontend::{Command, PromptAnswer};
use oclank_core::record::{Op, PermissionMode};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};

use crate::row::Row;

/// The answers in the order the menu lists them, with their key and text.
const ANSWERS: [(PromptAnswer, char, &str); 3] = [
    (PromptAnswer::Yes, 'y', "Yes"),
    (
        PromptAnswer::AllowEdits,
        'a',
        "Yes, and allow edits for the rest of this session",
    ),
    (PromptAnswer::No, 'n', "No"),
];

const CAPPED_ANSWERS: [(PromptAnswer, char, &str); 2] = [
    (PromptAnswer::Yes, 'y', "Yes"),
    (PromptAnswer::No, 'n', "No"),
];

const NO_ONLY: [(PromptAnswer, char, &str); 1] = [(PromptAnswer::No, 'n', "No")];

/// An open approval for operation `op`.
pub(crate) struct Prompt {
    op: Op,
    answers: &'static [(PromptAnswer, char, &'static str)],
    /// Index into `answers`.
    selected: usize,
    shell: bool,
}

impl Prompt {
    /// A prompt for `op` with its first answer selected.
    pub(crate) const fn new(op: Op, max_mode: PermissionMode) -> Self {
        let answers: &[_] = match max_mode {
            PermissionMode::ReadOnly | PermissionMode::Ask => &CAPPED_ANSWERS,
            PermissionMode::AutoEdit | PermissionMode::FullAuto => &ANSWERS,
        };
        Self {
            op,
            answers,
            selected: 0,
            shell: false,
        }
    }

    /// A command cannot be approved until its complete display has actually been rendered.
    pub(crate) const fn shell(op: Op) -> Self {
        Self {
            op,
            answers: &NO_ONLY,
            selected: 0,
            shell: true,
        }
    }

    /// Takes the result of fitting this command's complete display for actual scrollback output.
    pub(crate) const fn display_rendered(&mut self, complete: bool) {
        if self.shell {
            self.answers = if complete { &CAPPED_ANSWERS } else { &NO_ONLY };
            self.selected = 0;
        }
    }

    /// Preserves the selected answer when a fresh Project cap changes the menu.
    pub(crate) fn set_mode_cap(&mut self, max_mode: PermissionMode) {
        if self.shell {
            return;
        }
        let selected = self.answers[self.selected].0;
        self.answers = match max_mode {
            PermissionMode::ReadOnly | PermissionMode::Ask => &CAPPED_ANSWERS,
            PermissionMode::AutoEdit | PermissionMode::FullAuto => &ANSWERS,
        };
        self.selected = self
            .answers
            .iter()
            .position(|(answer, _, _)| *answer == selected)
            .unwrap_or(self.answers.len() - 1);
    }

    /// The operation this prompt answers.
    pub(crate) const fn op(&self) -> Op {
        self.op
    }

    /// Applies one key, and returns the answer it sends, if any.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let answer = match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.answers.len() - 1);
                return None;
            }
            KeyCode::Enter => self.answers[self.selected].0,
            KeyCode::Esc => PromptAnswer::No,
            KeyCode::Char(typed) => {
                self.answers
                    .iter()
                    .find(|(_, key, _)| *key == typed.to_ascii_lowercase())?
                    .0
            }
            _ => return None,
        };
        Some(Command::Answer {
            op: self.op,
            answer,
        })
    }

    /// The menu's rows, the selected answer marked and bold.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::plain(if self.shell && self.answers.len() == 1 {
            "Command display unavailable; approval disabled."
        } else if self.shell {
            "Run this command?"
        } else {
            "Make this change?"
        })];
        for (index, (_, key, text)) in self.answers.iter().enumerate() {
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

    #[test]
    fn each_key_takes_its_answer() {
        for (code, expected) in [
            (KeyCode::Char('y'), PromptAnswer::Yes),
            (KeyCode::Char('A'), PromptAnswer::AllowEdits),
            (KeyCode::Char('n'), PromptAnswer::No),
            (KeyCode::Esc, PromptAnswer::No),
            (KeyCode::Enter, PromptAnswer::Yes),
        ] {
            assert_eq!(
                answer(&mut Prompt::new(Seq(7), PermissionMode::FullAuto), code),
                Some(expected)
            );
        }
        assert_eq!(
            answer(
                &mut Prompt::new(Seq(7), PermissionMode::FullAuto),
                KeyCode::Char('x')
            ),
            None
        );
    }

    #[test]
    fn the_arrows_move_the_selection_enter_takes() {
        let mut prompt = Prompt::new(Seq(7), PermissionMode::FullAuto);
        assert_eq!(answer(&mut prompt, KeyCode::Up), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert!(
            prompt.rows()[2]
                .text()
                .starts_with("› Yes, and allow edits")
        );
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Down), None);
        assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
    }
    #[test]
    fn capped_prompts_offer_only_yes_and_no() {
        for mode in [PermissionMode::ReadOnly, PermissionMode::Ask] {
            let mut prompt = Prompt::new(Seq(7), mode);
            assert_eq!(prompt.rows().len(), 3);
            assert!(
                !prompt
                    .rows()
                    .iter()
                    .any(|row| row.text().contains("allow edits"))
            );
            assert_eq!(answer(&mut prompt, KeyCode::Char('a')), None);
            assert_eq!(answer(&mut prompt, KeyCode::Down), None);
            assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::No));
            assert_eq!(answer(&mut prompt, KeyCode::Up), None);
            assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(PromptAnswer::Yes));
        }
    }

    #[test]
    fn changing_caps_preserves_the_answer_or_falls_back_to_no() {
        for (before, after, steps, expected) in [
            (
                PermissionMode::Ask,
                PermissionMode::FullAuto,
                1,
                PromptAnswer::No,
            ),
            (
                PermissionMode::FullAuto,
                PermissionMode::Ask,
                1,
                PromptAnswer::No,
            ),
            (
                PermissionMode::FullAuto,
                PermissionMode::ReadOnly,
                2,
                PromptAnswer::No,
            ),
            (
                PermissionMode::Ask,
                PermissionMode::AutoEdit,
                0,
                PromptAnswer::Yes,
            ),
        ] {
            let mut prompt = Prompt::new(Seq(7), before);
            for _ in 0..steps {
                assert_eq!(answer(&mut prompt, KeyCode::Down), None);
            }
            prompt.set_mode_cap(after);
            assert_eq!(answer(&mut prompt, KeyCode::Enter), Some(expected));
        }
    }

    #[test]
    fn tightening_a_live_menu_removes_the_allow_edits_shortcut() {
        let mut prompt = Prompt::new(Seq(7), PermissionMode::FullAuto);
        prompt.set_mode_cap(PermissionMode::Ask);
        assert_eq!(answer(&mut prompt, KeyCode::Char('a')), None);
        assert!(
            !prompt
                .rows()
                .iter()
                .any(|row| row.text().contains("allow edits"))
        );
        prompt.set_mode_cap(PermissionMode::AutoEdit);
        assert_eq!(
            answer(&mut prompt, KeyCode::Char('a')),
            Some(PromptAnswer::AllowEdits)
        );
    }
}
