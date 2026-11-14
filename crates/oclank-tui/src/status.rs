//! The status line under the input: the session model, the permission mode,
//! what the session has spent, and whether a turn is running, each taken
//! from the records and the meter as they arrive.

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{Cost, Money, PermissionMode, RecordBody};
use oclank_core::redact::Redactor;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::{row, screen};

/// What the status line shows.
#[derive(Debug, Default)]
pub(crate) struct Status {
    /// As `endpoint/model`, from the latest `bindings` record.
    model: Option<String>,
    mode: Option<PermissionMode>,
    spent: Cost,
    working: bool,
}

impl Status {
    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::Permissions(event) => match event {
                oclank_core::frontend::PermissionEvent::Applied { mode, .. } => {
                    self.mode = Some(*mode);
                }
                oclank_core::frontend::PermissionEvent::CommandHandled
                | oclank_core::frontend::PermissionEvent::Loading
                | oclank_core::frontend::PermissionEvent::Question { .. }
                | oclank_core::frontend::PermissionEvent::Stopped { .. } => {}
            },
            EventKind::Meter(cost) => self.spent = *cost,
            EventKind::Record(appended) => match &appended.record.body {
                RecordBody::Bindings(bindings) => {
                    self.model = Some(bindings.session_model.to_string());
                }
                RecordBody::Policy(policy) => self.mode = Some(policy.mode),
                RecordBody::TurnStarted(_) => self.working = true,
                RecordBody::TurnFinished(_) | RecordBody::Shutdown(_) => self.working = false,
                RecordBody::Header(_)
                | RecordBody::SegmentClosed(_)
                | RecordBody::Repair(_)
                | RecordBody::Resumed(_)
                | RecordBody::Error(_)
                | RecordBody::Title(_)
                | RecordBody::UserInput(_)
                | RecordBody::Command(_)
                | RecordBody::RequestReserved(_)
                | RecordBody::RequestOutcome(_)
                | RecordBody::ModelOutput(_)
                | RecordBody::ToolCall(_)
                | RecordBody::PermissionDecided(_)
                | RecordBody::ApprovalRequested(_)
                | RecordBody::ApprovalAnswered(_)
                | RecordBody::ToolIntent(_)
                | RecordBody::ProcessStarted(_)
                | RecordBody::ToolOutcome(_)
                | RecordBody::Reconciled(_)
                | RecordBody::Checkpoint(_)
                | RecordBody::UndoIntent(_)
                | RecordBody::UndoOutcome(_)
                | RecordBody::CompactionStarted(_)
                | RecordBody::Compaction(_)
                | RecordBody::CompactionFailed(_) => {}
            },
            EventKind::TextDelta { .. }
            | EventKind::ReasoningDelta { .. }
            | EventKind::Change { .. }
            | EventKind::ShellPrompt { .. } => {}
        }
    }

    /// Whether a turn is running.
    #[must_use]
    pub(crate) const fn working(&self) -> bool {
        self.working
    }

    /// The line at `width`: screened by `redactor` as one unit, then cut to
    /// the start of it that fits, which is withheld when the screen would
    /// change it.
    #[must_use]
    pub(crate) fn line(&self, redactor: &Redactor, width: u16) -> Line<'static> {
        let spent = spent(self.spent);
        let mut parts = Vec::new();
        if let Some(model) = &self.model {
            parts.push(model.as_str());
        }
        if let Some(mode) = self.mode {
            parts.push(mode_name(mode));
        }
        parts.push(&spent);
        if self.working {
            parts.push("working, Esc to stop");
        }
        // Screened as ratatui will draw it, which drops what it cannot show
        // and would skip a grapheme wider than the line.
        let text = row::sanitize(&parts.join(" · ")).into_owned();
        let screened = redactor.screen(&text);
        let fitting = screen::fitting_prefix(&screened, width);
        if redactor.screen(fitting) != fitting {
            return screen::withheld_line(width);
        }
        Line::from(Span::styled(
            fitting.to_owned(),
            Style::new().add_modifier(Modifier::DIM),
        ))
    }
}

/// Command-line spellings shared by status and reload notices.
pub(crate) const fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::Ask => "ask",
        PermissionMode::AutoEdit => "auto-edit",
        PermissionMode::FullAuto => "full-auto",
    }
}

/// The amount spent, with what is still uncertain beside it.
fn spent(cost: Cost) -> String {
    if cost.uncertain == Money::ZERO {
        format!("${}", cost.charged)
    } else {
        format!("${} (+${} uncertain)", cost.charged, cost.uncertain)
    }
}

#[cfg(test)]
mod tests;
