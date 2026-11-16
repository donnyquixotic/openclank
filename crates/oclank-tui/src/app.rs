//! The interface's state and what a key does to it: the transcript, the
//! input and the status line, and the viewport they are drawn in, from top
//! to bottom the live rows, a rule, the input and the status line.

use std::sync::Arc;

use oclank_core::frontend::{Command, Event, EventKind, Submission};
use oclank_core::provider::ModelRef;
use oclank_core::record::{Binding, ForSession, InputSource, RecordBody};
use oclank_core::redact::Redactor;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Position};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::command::{self, MODEL_USAGE, ModelCommand, PermissionCommand, Typed};
use crate::input::{Edit, Input};
use crate::prompt::Prompt;
use crate::screen;
use crate::status::Status;
use crate::transcript::Transcript;

/// The interaction and option set that bind answer keys.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswerContext {
    Shell {
        id: oclank_core::frontend::ShellPromptId,
        always: bool,
    },
    Edit(oclank_core::record::Op, oclank_core::record::PermissionMode),
    Permissions(oclank_core::frontend::PermissionPromptId),
    Ownership(oclank_core::record::Op),
}

/// One session's interface.
pub struct App {
    redactor: Arc<Redactor>,
    transcript: Transcript,
    input: Input,
    status: Status,
    /// What `/model` lists.
    models: Vec<ModelRef>,
    /// The tool approval the keys answer while open.
    prompt: Option<Prompt>,
    /// The terminal alone clears this barrier after showing the display and draining old input.
    answers_blocked: bool,
    max_mode: oclank_core::record::PermissionMode,
    permissions: permissions::Permissions,
    ownership: ownership::Ownership,
}

/// The viewport's contents at one width, before they are fitted to its
/// height.
struct View {
    live: Vec<Line<'static>>,
    input: Vec<Line<'static>>,
    /// Where the cursor sits among the input's lines, if anywhere.
    cursor: Option<Position>,
    status: Line<'static>,
}

/// The rule and the status line.
const FIXED_ROWS: usize = 2;

impl App {
    /// The interface of a session whose output is screened by `redactor`,
    /// the session's.
    #[must_use]
    pub fn new(redactor: Arc<Redactor>) -> Self {
        Self {
            transcript: Transcript::new(Arc::clone(&redactor)),
            redactor,
            input: Input::default(),
            status: Status::default(),
            models: Vec::new(),
            prompt: None,
            answers_blocked: false,
            max_mode: oclank_core::record::PermissionMode::FullAuto,
            permissions: permissions::Permissions::default(),
            ownership: ownership::Ownership::default(),
        }
    }

    /// The interface with `models` listed as what `/model` can switch to.
    #[must_use]
    pub fn with_models(mut self, models: Vec<ModelRef>) -> Self {
        self.models = models;
        self
    }

    /// Limits the edit prompt to answers permitted by the session's validated Project cap.
    #[must_use]
    pub const fn with_mode_cap(mut self, max_mode: oclank_core::record::PermissionMode) -> Self {
        self.max_mode = max_mode;
        self
    }

    /// Takes in one event from the engine.
    pub fn apply(&mut self, event: &Event) {
        if let EventKind::ShellPrompt { id, menu } = &event.kind
            && !self
                .prompt
                .as_mut()
                .is_some_and(|prompt| prompt.menu(*id, menu))
        {
            return;
        }
        self.transcript.apply(event);
        self.ownership.apply(event, &self.redactor);
        self.status.apply(event);
        if let EventKind::Permissions(progress) = &event.kind {
            self.permissions.apply(progress);
        }
        if let EventKind::Permissions(oclank_core::frontend::PermissionEvent::Applied {
            max_mode,
            ..
        }) = &event.kind
        {
            self.max_mode = *max_mode;
            if let Some(prompt) = &mut self.prompt {
                prompt.set_mode_cap(*max_mode);
            }
        }
        if let EventKind::Record(appended) = &event.kind {
            match &appended.record.body {
                RecordBody::ApprovalRequested(requested) => {
                    let op = requested.op;
                    self.prompt = Some(match &requested.for_session {
                        _ if self.transcript.command_prompt(op) => Prompt::shell(op),
                        Some(ForSession::Edits) => Prompt::new(op, self.max_mode),
                        Some(ForSession::Reads { .. }) => Prompt::outside(op, true),
                        None => Prompt::outside(op, false),
                    });
                }
                RecordBody::ApprovalAnswered(answered)
                    if self
                        .prompt
                        .as_ref()
                        .is_some_and(|prompt| prompt.op() == answered.op) =>
                {
                    self.prompt = None;
                }
                RecordBody::TurnFinished(_) => self.prompt = None,
                _ => {}
            }
        }
    }

    /// Whether a turn or source reload is active, which decides what Esc and Ctrl+C do.
    #[must_use]
    pub const fn working(&self) -> bool {
        self.status.working() || self.permissions.active()
    }

    /// The highest-priority interaction that can take an authority-changing answer.
    pub(crate) fn answer_context(&self) -> Option<AnswerContext> {
        if self.permissions.owns_keys() {
            return self.permissions.prompt_id().map(AnswerContext::Permissions);
        }
        if let Some(op) = self.ownership.prompt_op() {
            return Some(AnswerContext::Ownership(op));
        }
        if self.prompt.as_ref().is_some_and(Prompt::awaiting_stage) {
            return None;
        }
        if let Some(id) = self.shell_prompt_id() {
            return Some(AnswerContext::Shell {
                id,
                always: self.prompt.as_ref().is_some_and(Prompt::always_offered),
            });
        }
        self.prompt
            .as_ref()
            .map(|prompt| AnswerContext::Edit(prompt.op(), self.max_mode))
    }

    /// Keeps new answer choices unavailable while the terminal drains pre-display input.
    pub(crate) const fn block_answers(&mut self, blocked: bool) {
        self.answers_blocked = blocked;
    }

    /// Whether the terminal still owes this display an input activation barrier.
    pub(crate) const fn answers_blocked(&self) -> bool {
        self.answers_blocked
    }

    /// The shell menu currently owning logical answer keys.
    pub(crate) fn shell_prompt_id(&self) -> Option<oclank_core::frontend::ShellPromptId> {
        if self.permissions.owns_keys() || self.ownership.active() {
            return None;
        }
        self.prompt.as_ref().and_then(Prompt::shell_id)
    }

    /// Applies one key, and returns the command it sends, if any. Esc stops
    /// the running turn; Ctrl+C stops it, or else clears the input, or else
    /// quits; Ctrl+D quits when the input is empty. A submitted line is
    /// input for the model, except `/model` and `/permissions`. Source
    /// questions take answer keys before edit approvals and default to No;
    /// pending source commands remain cancellable until acknowledged.
    pub fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let interrupt = ctrl && matches!(key.code, KeyCode::Char('c' | 'd'));
        if self.answers_blocked && !interrupt {
            let safe = match key.code {
                KeyCode::Esc => true,
                KeyCode::Char('n' | 'N') => self.answer_context().is_some(),
                KeyCode::Char('q') => self.ownership.active() && !self.permissions.owns_keys(),
                _ => false,
            };
            if !safe {
                return None;
            }
        }
        if self.permissions.owns_keys() && !ctrl {
            return self.permissions.key(key);
        }
        if self.ownership.active() && !ctrl {
            if key.code == KeyCode::Esc && self.working() {
                return Some(Command::Cancel);
            }
            return self.ownership.key(key);
        }
        if let Some(prompt) = &mut self.prompt
            && !ctrl
            && !prompt.awaiting_stage()
        {
            // One answer per prompt; the engine's record closes it.
            let answer = prompt.key(key);
            if answer.is_some() && !prompt.awaiting_stage() {
                self.prompt = None;
            }
            return answer;
        }
        match key.code {
            KeyCode::Esc if self.working() => Some(Command::Cancel),
            KeyCode::Char('c') if ctrl => {
                if self.working() {
                    Some(Command::Cancel)
                } else if self.input.is_empty() {
                    Some(Command::Quit)
                } else {
                    self.input.clear();
                    None
                }
            }
            KeyCode::Char('d') if ctrl && self.input.is_empty() => Some(Command::Quit),
            _ => match self.input.key(key) {
                Edit::Submitted(text) => self.submitted(text),
                Edit::Edited | Edit::Ignored => None,
            },
        }
    }

    fn submitted(&mut self, text: String) -> Option<Command> {
        match command::parse(text) {
            Typed::Permissions(PermissionCommand::Reload) => {
                if self.permissions.active() {
                    self.transcript
                        .notice(&["A permissions update is already in progress."]);
                    return None;
                }
                self.permissions.dispatched();
                Some(Command::ReloadPermissions)
            }
            Typed::Permissions(PermissionCommand::Usage) => {
                self.transcript.notice(&[command::PERMISSIONS_USAGE]);
                None
            }
            Typed::Input(text) => Some(Command::Submit(Submission {
                text,
                attachments: Vec::new(),
                images: Vec::new(),
                source: InputSource::Tui,
            })),
            Typed::Model(ModelCommand::Switch(model)) => Some(Command::SetModel(Binding {
                endpoint: model.endpoint.into(),
                model: model.model.into(),
                effort: None,
            })),
            Typed::Model(ModelCommand::List) => {
                self.transcript.notice(&command::model_list(&self.models));
                None
            }
            Typed::Model(ModelCommand::Usage) => {
                self.transcript.notice(&[MODEL_USAGE]);
                None
            }
        }
    }

    /// Inserts pasted text into the input.
    pub fn paste(&mut self, text: &str) {
        self.input.paste(text);
    }

    /// The transcript lines finished since the last call, wrapped to
    /// `width`, for the scrollback. Command approval stays disabled unless this pass
    /// emits that operation's complete screened display.
    pub fn take_finished(&mut self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for unit in self.transcript.take_finished() {
            let fitted = if unit.command.is_some() {
                screen::fit_command(&unit.rows, width, &self.redactor)
            } else {
                screen::fit_unit(&unit.rows, width, &self.redactor)
            };
            if let Some(prompt) = &mut self.prompt
                && unit.command.is_some()
                && unit.command == prompt.shell_id()
            {
                prompt.display_rendered(fitted.is_some());
            }
            lines.extend(fitted.unwrap_or_else(|| screen::withheld(width)));
        }
        lines
    }

    /// How many rows the viewport wants at `width`.
    #[must_use]
    pub fn height(&self, width: u16) -> usize {
        let view = self.view(width);
        view.live.len() + view.input.len() + FIXED_ROWS
    }

    fn view(&self, width: u16) -> View {
        let (input, cursor) = self.input.layout(width, &self.redactor);
        let prompt = if self.answers_blocked && self.answer_context().is_some() {
            Some(vec![crate::row::Row::plain("Review the display above.")])
        } else {
            self.permissions
                .rows()
                .or_else(|| self.ownership.rows())
                .or_else(|| self.prompt.as_ref().map(Prompt::rows))
        };
        View {
            live: self
                .transcript
                .live()
                .iter()
                .chain(prompt.as_ref())
                .flat_map(|unit| {
                    screen::fit_unit(unit, width, &self.redactor)
                        .unwrap_or_else(|| screen::withheld(width))
                })
                .collect(),
            input,
            cursor,
            status: self.status.line(&self.redactor, width),
        }
    }

    /// Draws the viewport into `frame`: the rule and the status line
    /// always, then as much of the input as fits around the cursor, and the
    /// newest live rows in what is left.
    pub fn draw(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        let view = self.view(area.width);
        let height = usize::from(area.height);
        let input_room = height.saturating_sub(FIXED_ROWS).max(1);
        let cursor_row = view.cursor.map_or(0, |cursor| usize::from(cursor.y));
        let skip = cursor_row.saturating_sub(input_room - 1);
        let input: Vec<_> = view.input.into_iter().skip(skip).take(input_room).collect();
        let live_room = height.saturating_sub(FIXED_ROWS + input.len());
        let older = view.live.len().saturating_sub(live_room);
        let live: Vec<_> = view.live.into_iter().skip(older).collect();
        let rows = |count: usize| Constraint::Length(u16::try_from(count).unwrap_or(u16::MAX));
        let [live_area, rule_area, input_area, status_area] =
            Layout::vertical([rows(live_room), rows(1), rows(input.len()), rows(1)]).areas(area);
        let rule = "─".repeat(usize::from(area.width));
        frame.render_widget(Paragraph::new(live), live_area);
        frame.render_widget(
            Paragraph::new(rule).style(Style::new().add_modifier(Modifier::DIM)),
            rule_area,
        );
        frame.render_widget(Paragraph::new(input), input_area);
        frame.render_widget(Paragraph::new(view.status), status_area);
        // A cursor with no cell of the input to sit in stays hidden.
        if let Some(cursor) = view.cursor
            && let Ok(row) = u16::try_from(usize::from(cursor.y) - skip)
            && row < input_area.height
            && cursor.x < input_area.width
        {
            frame.set_cursor_position(Position::new(input_area.x + cursor.x, input_area.y + row));
        }
    }
}

#[cfg(test)]
mod tests;

mod permissions;

mod ownership;
