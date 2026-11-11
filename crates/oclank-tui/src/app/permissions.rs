//! Exact-token source questions take keyboard priority over operation approvals and default to No.

use oclank_core::frontend::{Command, PermissionEvent, PermissionPromptId};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::row::Row;

/// Source interaction is independent of operation approval and the model draft.
#[derive(Default)]
pub(super) enum Permissions {
    #[default]
    Idle,
    Loading,
    Question {
        id: PermissionPromptId,
        accepted: bool,
    },
}

impl Permissions {
    /// Replaces prior consent state whenever a newly collected comparison arrives.
    pub(super) const fn apply(&mut self, event: &PermissionEvent) {
        *self = match event {
            PermissionEvent::Loading => Self::Loading,
            PermissionEvent::Question { id, .. } => Self::Question {
                id: *id,
                accepted: false,
            },
            PermissionEvent::Applied { .. } | PermissionEvent::Stopped { .. } => Self::Idle,
        };
    }

    /// Whether cancellation has source work or consent to stop.
    pub(super) const fn active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
    /// Whether a source answer owns the keyboard.
    pub(super) const fn question(&self) -> bool {
        matches!(self, Self::Question { .. })
    }

    /// Answers once with the retained comparison token.
    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let Self::Question { id, accepted } = self else {
            return None;
        };
        let answer = answer(key.code, accepted)?;
        let command = Command::AnswerPermissions {
            id: *id,
            accepted: answer,
        };
        *self = Self::Loading;
        Some(command)
    }

    /// Places the selected source answer below its comparison.
    pub(super) fn rows(&self) -> Option<Vec<Row>> {
        let Self::Question { accepted, .. } = self else {
            return None;
        };
        Some(vec![
            Row::plain("Accept these permission changes?"),
            Row::plain(if *accepted {
                "› Yes (y)"
            } else {
                "  Yes (y)"
            }),
            Row::plain(if *accepted { "  No (n)" } else { "› No (n)" }),
        ])
    }
}

/// Interprets two-choice keys without edit approval shortcuts.
const fn answer(key: KeyCode, accepted: &mut bool) -> Option<bool> {
    match key {
        KeyCode::Up => {
            *accepted = true;
            None
        }
        KeyCode::Down => {
            *accepted = false;
            None
        }
        KeyCode::Enter => Some(*accepted),
        KeyCode::Esc | KeyCode::Char('n' | 'N') => Some(false),
        KeyCode::Char('y' | 'Y') => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_select_and_shortcuts_answer_without_reusing_edit_choices() {
        let mut accepted = false;
        assert_eq!(answer(KeyCode::Enter, &mut accepted), Some(false));
        assert_eq!(answer(KeyCode::Char('a'), &mut accepted), None);
        assert_eq!(answer(KeyCode::Up, &mut accepted), None);
        assert_eq!(answer(KeyCode::Enter, &mut accepted), Some(true));
        assert_eq!(answer(KeyCode::Esc, &mut accepted), Some(false));
        assert_eq!(answer(KeyCode::Down, &mut accepted), None);
        assert_eq!(answer(KeyCode::Enter, &mut accepted), Some(false));
        assert_eq!(answer(KeyCode::Char('Y'), &mut accepted), Some(true));
        assert_eq!(answer(KeyCode::Char('N'), &mut accepted), Some(false));
    }
}
