//! Approval keys belong to one menu. Command and rule acceptance remain disabled until that exact generation's complete display reaches scrollback.

use crate::row::Row;
use oclank_core::frontend::{Command, PromptAnswer, ShellAnswer, ShellMenu, ShellPromptId};
use oclank_core::record::{Op, PermissionMode};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};

/// Tags each answer with the edit or command protocol it belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Edit(PromptAnswer),
    Shell(ShellAnswer),
}
/// An offered answer, keyboard shortcut and display label.
type Choice = (Answer, char, &'static str);
/// Approves an edit without changing the mode.
const YES: Choice = (Answer::Edit(PromptAnswer::Yes), 'y', "Yes");
/// Denies an edit, including through Esc.
const NO: Choice = (Answer::Edit(PromptAnswer::No), 'n', "No");
/// Relaxes edit prompts for the session, subject to the Project cap.
const ALLOW: Choice = (
    Answer::Edit(PromptAnswer::ForSession),
    'a',
    "Yes, and allow edits for the rest of this session",
);
/// Approves reads beneath the prompt's directory outside the workspace for the session.
const READS: Choice = (
    Answer::Edit(PromptAnswer::ForSession),
    'a',
    "Yes, and allow reads in this directory for the rest of this session",
);
/// Approves this command once.
const RUN: Choice = (Answer::Shell(ShellAnswer::Yes), 'y', "Yes");
/// Denies the command from either menu stage.
const DENY: Choice = (Answer::Shell(ShellAnswer::No), 'n', "No");
/// Requests a rule preview without recording approval.
const ALWAYS: Choice = (
    Answer::Shell(ShellAnswer::Always),
    'a',
    "Always, after reviewing a rule",
);
/// Consents to storing the exact displayed rule.
const ACCEPT: Choice = (
    Answer::Shell(ShellAnswer::Accept),
    'y',
    "Accept and save this rule",
);
/// Returns to command consent without accepting the rule.
const BACK: Choice = (Answer::Shell(ShellAnswer::Back), 'b', "Back");

/// One edit cap or stage-bound command display whose completeness controls acceptance.
enum Kind {
    Edit(PermissionMode),
    /// A file tool reaching outside the workspace: a read may be allowed for
    /// the session, an edit only once.
    Outside {
        read: bool,
    },
    Command {
        id: ShellPromptId,
        always: bool,
        complete: bool,
    },
    Rule {
        id: ShellPromptId,
        complete: bool,
    },
}

/// The next menu requested without durably answering command consent.
#[derive(Clone, Copy)]
enum NextStage {
    /// Current eligibility may instead return a command menu without a preview.
    Preview,
    Command,
}

/// One edit or stage-bound command menu.
pub(crate) struct Prompt {
    op: Op,
    kind: Kind,
    selected: usize,
    pending: Option<NextStage>,
}
impl Prompt {
    /// A menu for a file tool reaching outside the workspace.
    pub(crate) const fn outside(op: Op, read: bool) -> Self {
        Self {
            op,
            kind: Kind::Outside { read },
            selected: 0,
            pending: None,
        }
    }

    /// An edit menu bounded by its current Project cap.
    pub(crate) const fn new(op: Op, max_mode: PermissionMode) -> Self {
        Self {
            op,
            kind: Kind::Edit(max_mode),
            selected: 0,
            pending: None,
        }
    }
    /// A command menu starts with denial only until the actual display is fitted.
    pub(crate) const fn shell(op: Op) -> Self {
        Self {
            op,
            kind: Kind::Command {
                id: ShellPromptId::initial(op),
                always: false,
                complete: false,
            },
            selected: 0,
            pending: None,
        }
    }
    /// Installs a new stage; initial option metadata preserves the already measured fit.
    pub(crate) fn menu(&mut self, id: ShellPromptId, menu: &ShellMenu) -> bool {
        let Some(current) = self.stage_id() else {
            return false;
        };
        let matches = match (self.pending, menu) {
            (None, ShellMenu::Initial { .. }) => current == id && id.generation == 0,
            (Some(NextStage::Preview), ShellMenu::Rule { .. })
            | (Some(NextStage::Preview | NextStage::Command), ShellMenu::Command { .. }) => {
                current.op == id.op && current.generation.checked_add(1) == Some(id.generation)
            }
            _ => false,
        };
        if !matches {
            return false;
        }
        self.pending = None;
        match menu {
            ShellMenu::Initial { always } => {
                let selected = self.choices()[self.selected].0;
                if let Kind::Command {
                    id: current,
                    always: offered,
                    ..
                } = &mut self.kind
                    && *current == id
                {
                    *offered = *always;
                }
                self.retain_selection(selected);
            }
            ShellMenu::Command { always, .. } => {
                self.kind = Kind::Command {
                    id,
                    always: *always,
                    complete: false,
                };
                self.selected = 0;
            }
            ShellMenu::Rule { .. } => {
                self.kind = Kind::Rule {
                    id,
                    complete: false,
                };
                self.selected = 0;
            }
        }
        true
    }
    /// Whether this command menu offers the authority-changing rule preview.
    pub(crate) const fn always_offered(&self) -> bool {
        matches!(self.kind, Kind::Command { always: true, .. })
    }

    /// The menu identity whose actual fitted display may enable acceptance.
    pub(crate) const fn shell_id(&self) -> Option<ShellPromptId> {
        if self.awaiting_stage() {
            return None;
        }
        self.stage_id()
    }
    /// Whether a nonfinal answer is waiting for its exact next menu generation.
    pub(crate) const fn awaiting_stage(&self) -> bool {
        self.pending.is_some()
    }
    /// The retained shell stage, including while its requested transition is pending.
    const fn stage_id(&self) -> Option<ShellPromptId> {
        match self.kind {
            Kind::Edit(_) | Kind::Outside { .. } => None,
            Kind::Command { id, .. } | Kind::Rule { id, .. } => Some(id),
        }
    }
    /// Takes completeness only from this menu's actual scrollback rendering pass.
    pub(crate) const fn display_rendered(&mut self, complete: bool) {
        match &mut self.kind {
            Kind::Edit(_) | Kind::Outside { .. } => (),
            Kind::Command {
                complete: shown, ..
            }
            | Kind::Rule {
                complete: shown, ..
            } => *shown = complete,
        }
        self.selected = 0;
    }
    /// Offers acceptance only when this menu has its required complete display.
    const fn choices(&self) -> &'static [Choice] {
        match self.kind {
            Kind::Edit(PermissionMode::ReadOnly | PermissionMode::Ask)
            | Kind::Outside { read: false } => &[YES, NO],
            Kind::Edit(PermissionMode::AutoEdit | PermissionMode::FullAuto) => &[YES, ALLOW, NO],
            Kind::Outside { read: true } => &[YES, READS, NO],
            Kind::Command {
                complete: false, ..
            } => &[DENY],
            Kind::Command { always: true, .. } => &[RUN, ALWAYS, DENY],
            Kind::Command { always: false, .. } => &[RUN, DENY],
            Kind::Rule {
                complete: false, ..
            } => &[BACK, DENY],
            Kind::Rule { complete: true, .. } => &[ACCEPT, BACK, DENY],
        }
    }
    /// Edit cap changes retain the chosen answer when still offered.
    pub(crate) fn set_mode_cap(&mut self, max_mode: PermissionMode) {
        if !matches!(self.kind, Kind::Edit(_)) {
            return;
        }
        let selected = self.choices()[self.selected].0;
        self.kind = Kind::Edit(max_mode);
        self.retain_selection(selected);
    }

    /// Keeps the chosen answer, falling back to denial when it is no longer offered.
    fn retain_selection(&mut self, selected: Answer) {
        self.selected = self
            .choices()
            .iter()
            .position(|(answer, _, _)| *answer == selected)
            .unwrap_or_else(|| self.choices().len() - 1);
    }
    /// The operation whose durable request this menu belongs to.
    pub(crate) const fn op(&self) -> Op {
        self.op
    }
    /// Handles one key, retaining the exact operation and menu generation in its answer.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        if self.awaiting_stage() {
            return None;
        }
        let answer = match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.choices().len() - 1);
                return None;
            }
            KeyCode::Enter => self.choices()[self.selected].0,
            KeyCode::Esc => {
                if self.shell_id().is_some() {
                    DENY.0
                } else {
                    NO.0
                }
            }
            KeyCode::Char(typed) => {
                self.choices()
                    .iter()
                    .find(|(_, code, _)| *code == typed.to_ascii_lowercase())?
                    .0
            }
            _ => return None,
        };
        Some(match answer {
            Answer::Edit(answer) => Command::Answer {
                op: self.op,
                answer,
            },
            Answer::Shell(answer) => {
                let id = self.shell_id()?;
                self.pending = match answer {
                    ShellAnswer::Always => Some(NextStage::Preview),
                    ShellAnswer::Back => Some(NextStage::Command),
                    ShellAnswer::Yes | ShellAnswer::No | ShellAnswer::Accept => None,
                };
                Command::AnswerShell { id, answer }
            }
        })
    }
    /// Shows only answers whose display and stage currently permit them.
    pub(crate) fn rows(&self) -> Vec<Row> {
        if self.awaiting_stage() {
            return Vec::new();
        }
        let heading = match self.kind {
            Kind::Edit(_) | Kind::Outside { read: false } => "Make this change?",
            Kind::Outside { read: true } => "Read outside the workspace?",
            Kind::Command { complete: true, .. } => "Run this command?",
            Kind::Command {
                complete: false, ..
            } => "Command display unavailable; approval disabled.",
            Kind::Rule { complete: true, .. } => "Save this rule?",
            Kind::Rule {
                complete: false, ..
            } => "Rule display unavailable; acceptance disabled.",
        };
        let mut rows = vec![Row::plain(heading)];
        for (index, (_, key, text)) in self.choices().iter().enumerate() {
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
            (KeyCode::Char('A'), PromptAnswer::ForSession),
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
    fn outside_reads_offer_the_directory_for_the_session_and_outside_edits_do_not() {
        let mut read = Prompt::outside(Seq(7), true);
        let rows: Vec<_> = read.rows().iter().map(Row::text).collect();
        assert_eq!(rows[0], "Read outside the workspace?");
        assert!(
            rows[2].contains("allow reads in this directory"),
            "{rows:?}"
        );
        assert_eq!(
            answer(&mut read, KeyCode::Char('a')),
            Some(PromptAnswer::ForSession)
        );
        let mut edit = Prompt::outside(Seq(7), false);
        assert_eq!(edit.rows().len(), 3);
        assert_eq!(answer(&mut edit, KeyCode::Char('a')), None);
        assert_eq!(
            answer(&mut edit, KeyCode::Char('y')),
            Some(PromptAnswer::Yes)
        );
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
            Some(PromptAnswer::ForSession)
        );
    }
}
