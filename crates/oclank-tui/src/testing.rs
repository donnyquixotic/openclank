//! Helpers the tests share: events as the engine sends them, and rows drawn
//! as a terminal would show them.

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{
    Appended, Binding, Bindings, Budgets, ConfigSource, ContentHash, ContextSummary, Cost, Op,
    Record, RecordBody, Seq, SessionId, TurnEnd, TurnFinished, TurnStarted, Usage,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::row::Row;

/// `rows` wrapped to `width` and drawn into a buffer just tall enough.
pub(crate) fn draw(rows: &[Row], width: u16) -> Buffer {
    let lines: Vec<_> = rows.iter().flat_map(|row| row.wrap(width)).collect();
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
    for (y, line) in (0..height).zip(&lines) {
        buffer.set_line(0, y, line, width);
    }
    buffer
}

/// `rows` wrapped to `width`, as the text of each line.
pub(crate) fn texts(rows: &[Row], width: u16) -> Vec<String> {
    rows.iter()
        .flat_map(|row| row.wrap(width))
        .map(|line| line.to_string())
        .collect()
}

/// The operation every test reply belongs to.
pub(crate) const OP: Op = Seq(7);

/// An event of a root session.
pub(crate) fn event(kind: EventKind) -> Event {
    Event {
        session: SessionId::generate(),
        depth: 0,
        kind,
    }
}

/// The event of a record holding `body`.
pub(crate) fn record(body: RecordBody) -> Event {
    let record = Record {
        seq: Seq(1),
        at: String::new(),
        body,
        redacted: false,
    };
    event(EventKind::Record(Box::new(Appended {
        seq: record.seq,
        line: String::new(),
        record,
    })))
}

/// Reply text streamed for `attempt` of [`OP`].
pub(crate) fn delta(attempt: u32, text: &str) -> Event {
    event(EventKind::TextDelta {
        op: OP,
        attempt,
        text: text.to_owned(),
    })
}

/// The first turn starting.
pub(crate) fn turn_started() -> Event {
    record(RecordBody::TurnStarted(TurnStarted {
        tools: None,
        turn: 1,
        inputs: Vec::new(),
        policy: Seq(1),
        bindings: Seq(2),
        depth: 0,
        context: ContextSummary {
            prefix_hash: ContentHash::of(b""),
            estimated_tokens: 0,
        },
    }))
}

/// The first turn ending for `reason`.
pub(crate) fn turn_finished(reason: TurnEnd) -> Event {
    record(RecordBody::TurnFinished(TurnFinished {
        turn: 1,
        reason,
        steps: 1,
        usage: Usage::default(),
        cost_usd: Cost::default(),
    }))
}

/// Bindings from `source` with every role on `model` at `openrouter`.
pub(crate) fn bindings(source: ConfigSource, model: &str) -> RecordBody {
    let binding = Binding {
        endpoint: "openrouter".to_owned(),
        model: model.to_owned(),
        effort: None,
    };
    RecordBody::Bindings(Bindings {
        planner: binding.clone(),
        implementer: binding.clone(),
        reviewer: binding.clone(),
        session_model: binding,
        budgets: Budgets {
            session_usd: None,
            task_usd: None,
        },
        style: "default".to_owned(),
        source,
    })
}
