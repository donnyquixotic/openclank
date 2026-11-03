use oclank_core::frontend::EventKind;
use oclank_core::record::{
    Binding, Bindings, Budgets, ConfigSource, Cost, Money, RecordBody, TurnEnd,
};
use oclank_core::redact::Redactor;

use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Widget};

use super::Status;
use crate::testing::{event, record, turn_finished, turn_started};

fn bindings(model: &str) -> RecordBody {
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
        source: ConfigSource::Initial,
    })
}

fn money(text: &str) -> Money {
    text.parse().unwrap_or(Money::ZERO)
}

fn shown(status: &Status, redactor: &Redactor) -> String {
    status.line(redactor, 120).to_string()
}

#[test]
fn shows_the_model_the_spending_and_a_running_turn() {
    let redactor = Redactor::new();
    let mut status = Status::default();
    assert_eq!(shown(&status, &redactor), "$0");
    status.apply(&record(bindings("anthropic/claude-haiku-5.5")));
    status.apply(&event(EventKind::Meter(Cost {
        charged: money("0.0000038"),
        uncertain: Money::ZERO,
    })));
    assert_eq!(
        shown(&status, &redactor),
        "openrouter/anthropic/claude-haiku-5.5 · $0.0000038"
    );
    status.apply(&turn_started());
    assert!(status.working());
    status.apply(&event(EventKind::Meter(Cost {
        charged: money("0.01"),
        uncertain: money("0.02"),
    })));
    assert_eq!(
        shown(&status, &redactor),
        "openrouter/anthropic/claude-haiku-5.5 · $0.01 (+$0.02 uncertain) · working, Esc to stop"
    );
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(!status.working());
}

#[test]
fn screens_the_line_as_one_unit() {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value("secret-model-name"), Ok(()));
    let mut status = Status::default();
    status.apply(&record(bindings("secret-model-name")));
    assert_eq!(
        shown(&status, &redactor),
        "openrouter/[REDACTED:credential] · $0"
    );
}

#[test]
fn screens_the_line_as_ratatui_draws_it() {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value("abcdefgh-1234"), Ok(()));
    let mut status = Status::default();
    status.apply(&record(bindings("abcdefgh\u{1}-1234")));
    let mut buffer = Buffer::empty(Rect::new(0, 0, 60, 1));
    Paragraph::new(status.line(&redactor, 60)).render(buffer.area, &mut buffer);
    let drawn: String = buffer.content.iter().map(Cell::symbol).collect();
    assert!(!drawn.contains("abcdefgh-1234"), "{drawn:?}");
}

#[test]
fn fits_the_line_without_skipping_a_grapheme_too_wide_for_it() {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value("abcdefgh"), Ok(()));
    let mut status = Status::default();
    let model = format!("abcd\u{754C}{}efgh", "\u{FF9E}".repeat(24));
    status.apply(&record(bindings(&model)));
    let line = status.line(&redactor, 20);
    let mut buffer = Buffer::empty(Rect::new(0, 0, 20, 1));
    Paragraph::new(line.clone()).render(buffer.area, &mut buffer);
    let drawn: String = buffer.content.iter().map(Cell::symbol).collect();
    assert!(!drawn.contains("abcdefgh"), "{drawn:?}");
    assert_eq!(line.to_string(), "openrouter/abcd");
}
