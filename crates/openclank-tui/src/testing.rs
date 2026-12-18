//! Helpers the tests share: events as the engine sends them, and rows drawn
//! as a terminal would show them.

use openclank_core::frontend::{Event, EventKind};
use openclank_core::record::{
    Appended, Binding, Header, ModelSet, Op, PermissionMode, Record, RecordBody, SCHEMA, Seq,
    SessionId, Spending, TurnEnd, TurnFinished, TurnStarted, Usage,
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
        kind,
    }
}

/// The event of a record holding `body`.
pub(crate) fn record(body: RecordBody) -> Event {
    let record = Record {
        seq: Seq(1),
        session: SessionId::generate(),
        at: String::new(),
        body,
    };
    event(EventKind::Record(Box::new(Appended {
        line: String::new(),
        record,
    })))
}

/// A record of `body` written `at`, as the session writes the time.
pub(crate) fn written(at: &str, body: RecordBody) -> Event {
    let mut event = record(body);
    if let EventKind::Record(appended) = &mut event.kind {
        at.clone_into(&mut appended.record.at);
    }
    event
}

/// The intent of the `todo` call `op`, setting the list to `steps`, each
/// its text and its status as the model writes it.
pub(crate) fn todo(op: u64, steps: &[(&str, &str)]) -> Event {
    let items: Vec<_> = steps
        .iter()
        .map(|(text, status)| serde_json::json!({ "text": text, "status": status }))
        .collect();
    record(RecordBody::ToolIntent(openclank_core::record::ToolIntent {
        op: Seq(op),
        tool: "todo".to_owned(),
        args: serde_json::json!({ "items": items })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        sandbox: None,
    }))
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
    record(turn_body())
}

/// The first turn's start, as its record holds it.
pub(crate) fn turn_body() -> RecordBody {
    RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs: Vec::new(),
        mode: PermissionMode::Ask,
        model: on_openrouter("vendor/model"),
    })
}

/// The first turn ending for `reason`.
pub(crate) fn turn_finished(reason: TurnEnd) -> Event {
    record(RecordBody::TurnFinished(TurnFinished {
        turn: 1,
        reason,
        steps: 1,
        usage: Usage::default(),
        cost_usd: Spending::default(),
    }))
}

/// `model` at `openrouter`.
fn on_openrouter(model: &str) -> Binding {
    Binding {
        endpoint: "openrouter".to_owned(),
        model: model.to_owned(),
        effort: None,
    }
}

/// The header of a session that starts on `model` at `openrouter`.
pub(crate) fn header(model: &str) -> RecordBody {
    RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: "/work".to_owned(),
        model: on_openrouter(model),
        openclank: "0.0.0".to_owned(),
        forked: None,
    })
}

/// A switch to `model` at `openrouter`.
pub(crate) fn switched(model: &str) -> RecordBody {
    RecordBody::Model(ModelSet {
        model: on_openrouter(model),
    })
}
