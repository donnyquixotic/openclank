//! The status line under the input: the session model, the permission mode,
//! what the session has spent, and whether a turn is running, each taken
//! from the records and the meter as they arrive.

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{Money, PermissionMode, RecordBody, Spending};
use oclank_core::redact::Redactor;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::{row, screen};

/// What the status line shows.
#[derive(Debug, Default)]
pub(crate) struct Status {
    /// As `endpoint/model`, from the header or the latest switch.
    model: Option<String>,
    mode: Option<PermissionMode>,
    spent: Spending,
    working: bool,
}

impl Status {
    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::Meter(cost) => self.spent = *cost,
            EventKind::Record(appended) => self.record(&appended.record.body),
            EventKind::TextDelta { .. }
            | EventKind::ReasoningDelta { .. }
            | EventKind::Change { .. }
            | EventKind::Permissions(_) => {}
        }
    }

    /// Takes in one record.
    pub(crate) fn record(&mut self, body: &RecordBody) {
        match body {
            RecordBody::Header(header) => self.model = Some(header.model.to_string()),
            RecordBody::Model(set) => self.model = Some(set.model.to_string()),
            RecordBody::Mode(set) => self.mode = Some(set.mode),
            RecordBody::TurnStarted(_) => self.working = true,
            RecordBody::TurnFinished(_) | RecordBody::Shutdown(_) => self.working = false,
            RecordBody::Repair(_)
            | RecordBody::Resumed
            | RecordBody::Error(_)
            | RecordBody::UserInput(_)
            | RecordBody::RequestStarted(_)
            | RecordBody::RequestOutcome(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ToolCall(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ToolOutcome(_) => {}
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

/// The amount spent, and whether some of it has no price.
fn spent(spent: Spending) -> String {
    match spent {
        Spending {
            unpriced: false,
            usd,
        } => format!("${usd}"),
        Spending {
            unpriced: true,
            usd,
        } if usd == Money::ZERO => "price unknown".to_owned(),
        Spending {
            unpriced: true,
            usd,
        } => format!("${usd} + price unknown"),
    }
}

#[cfg(test)]
mod tests;
