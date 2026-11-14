//! Exact-token source questions take keyboard priority over operation approvals and default to No.

use oclank_core::frontend::{Command, PermissionEvent, PermissionPromptId};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::row::Row;

/// Source interaction is independent of operation approval and the model draft.
#[derive(Default)]
pub(super) struct Permissions {
    state: State,
    // The one local command stays pending across unrelated automatic progress.
    awaiting: bool,
}

/// The latest engine interaction, independent of local command acknowledgement.
#[derive(Default)]
enum State {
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
        self.state = match event {
            PermissionEvent::CommandHandled => {
                self.awaiting = false;
                return;
            }
            PermissionEvent::Loading => State::Loading,
            PermissionEvent::Question { id, .. } => State::Question {
                id: *id,
                accepted: false,
            },
            PermissionEvent::Applied { .. } | PermissionEvent::Stopped { .. } => State::Idle,
        };
    }

    /// Keeps local dispatch pending until its ordered command acknowledgement.
    pub(super) const fn dispatched(&mut self) {
        self.awaiting = true;
    }

    /// Whether cancellation has source work or consent to stop.
    pub(super) const fn active(&self) -> bool {
        self.awaiting || !matches!(self.state, State::Idle)
    }

    /// The comparison whose answers currently own the keyboard.
    pub(super) const fn prompt_id(&self) -> Option<PermissionPromptId> {
        if self.awaiting {
            return None;
        }
        match self.state {
            State::Question { id, .. } => Some(id),
            State::Idle | State::Loading => None,
        }
    }

    /// Pending commands and questions take keys before operation approvals.
    pub(super) const fn owns_keys(&self) -> bool {
        self.awaiting || matches!(self.state, State::Question { .. })
    }

    /// Answers once with the retained comparison token, or cancels pending dispatch.
    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        if self.awaiting {
            return (key.code == KeyCode::Esc).then_some(Command::Cancel);
        }
        let State::Question { id, accepted } = &mut self.state else {
            return None;
        };
        let answer = answer(key.code, accepted)?;
        let command = Command::AnswerPermissions {
            id: *id,
            accepted: answer,
        };
        self.dispatched();
        Some(command)
    }

    /// Places the selected source answer below its comparison.
    pub(super) fn rows(&self) -> Option<Vec<Row>> {
        if self.awaiting {
            return Some(Vec::new());
        }
        let State::Question { accepted, .. } = &self.state else {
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
