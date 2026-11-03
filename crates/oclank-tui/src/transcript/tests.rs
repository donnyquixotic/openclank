use std::sync::Arc;

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{
    Accounting, Appended, Cost, EngineError, ErrorClass, ErrorInfo, InputSource, InputState,
    ModelOutput, Record, RecordBody, RequestOutcome, RequestStatus, Seq, SessionId, TurnEnd,
    TurnFinished, Usage, UserInput,
};
use oclank_core::redact::Redactor;

use super::Transcript;
use crate::testing::texts;

const OP: Seq = Seq(7);
const KEY: &str = "abcdefgh-1234";
const NONE: [&str; 0] = [];

fn event(kind: EventKind) -> Event {
    Event {
        session: SessionId::generate(),
        depth: 0,
        kind,
    }
}

fn record(body: RecordBody) -> Event {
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

fn delta(attempt: u32, text: &str) -> Event {
    event(EventKind::TextDelta {
        op: OP,
        attempt,
        text: text.to_owned(),
    })
}

fn output(attempt: u32) -> Event {
    record(RecordBody::ModelOutput(ModelOutput {
        op: OP,
        attempt,
        content: Vec::new(),
        partial: false,
        truncated_output: false,
    }))
}

fn input(text: &str, state: InputState) -> Event {
    record(RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Tui,
        state,
    }))
}

fn turn_finished(reason: TurnEnd) -> Event {
    record(RecordBody::TurnFinished(TurnFinished {
        turn: 1,
        reason,
        steps: 1,
        usage: Usage::default(),
        cost_usd: Cost::default(),
    }))
}

fn transcript() -> Transcript {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(KEY), Ok(()));
    Transcript::new(Arc::new(redactor))
}

fn finished(transcript: &mut Transcript) -> Vec<String> {
    texts(&transcript.take_finished(), 80)
}

fn live(transcript: &Transcript) -> Vec<String> {
    texts(&transcript.live(), 80)
}

/// The finished rows of `source` streamed in `deltas` and then ended.
fn streamed<'a>(deltas: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut transcript = transcript();
    for text in deltas {
        transcript.apply(&delta(1, text));
    }
    transcript.apply(&output(1));
    finished(&mut transcript)
}

const REPLY: &str = "# Plan\n\nFirst *this*,\nthen that.\n\n- one\n- two\n\n  more about two\n\n```\nlet a = 1;\n\n\nlet b = 2;\n```\n\n3. three\n\n4. four\n\nDone.";

#[test]
fn a_reply_ends_the_same_however_its_text_was_split() {
    let whole = streamed([REPLY]);
    assert_eq!(
        whole,
        [
            "Plan",
            "",
            "First this,",
            "then that.",
            "",
            "• one",
            "• two",
            "",
            "  more about two",
            "",
            "  let a = 1;",
            "  ",
            "  ",
            "  let b = 2;",
            "",
            "3. three",
            "",
            "4. four",
            "",
            "Done.",
        ]
    );
    for at in 1..REPLY.len() {
        assert_eq!(
            streamed([&REPLY[..at], &REPLY[at..]]),
            whole,
            "split at {at}"
        );
    }
    let bytes: Vec<&str> = (0..REPLY.len()).map(|at| &REPLY[at..=at]).collect();
    assert_eq!(streamed(bytes), whole);
}

#[test]
fn finishes_a_block_once_the_next_one_starts() {
    let mut transcript = transcript();
    transcript.apply(&delta(1, "one\n\n"));
    assert_eq!(finished(&mut transcript), NONE);
    assert_eq!(live(&transcript), ["one"]);
    transcript.apply(&delta(1, "tw"));
    assert_eq!(finished(&mut transcript), ["one"]);
    assert_eq!(live(&transcript), ["", "tw"]);
}

#[test]
fn keeps_a_fenced_block_live_until_it_closes() {
    let mut transcript = transcript();
    transcript.apply(&delta(1, "```\na\n\nb\n\n"));
    assert_eq!(finished(&mut transcript), NONE);
    transcript.apply(&delta(1, "```\n\nafter"));
    assert_eq!(finished(&mut transcript), ["  a", "  ", "  b", "  "]);
    assert_eq!(live(&transcript), ["", "after"]);
}

#[test]
fn an_indented_line_after_a_blank_continues_the_block() {
    let mut transcript = transcript();
    transcript.apply(&delta(1, "- a\n\n  b"));
    assert_eq!(finished(&mut transcript), NONE);
}

#[test]
fn shows_immediate_input_at_once_and_queued_input_after_the_turn() {
    let mut transcript = transcript();
    transcript.apply(&input("hello\nthere", InputState::Immediate));
    assert_eq!(finished(&mut transcript), ["› hello", "  there"]);
    transcript.apply(&delta(1, "answer"));
    transcript.apply(&input("next", InputState::Queued));
    assert_eq!(live(&transcript), ["", "answer", "", "› next (queued)"]);
    transcript.apply(&output(1));
    assert_eq!(finished(&mut transcript), ["", "answer"]);
    transcript.apply(&turn_finished(TurnEnd::Cancelled));
    assert_eq!(
        finished(&mut transcript),
        ["", "cancelled", "", "› next (queued)"]
    );
    assert_eq!(live(&transcript), NONE);
}

#[test]
fn a_new_attempt_finishes_the_text_of_the_one_before() {
    let mut transcript = transcript();
    transcript.apply(&delta(1, "partial"));
    transcript.apply(&delta(2, "retried"));
    assert_eq!(finished(&mut transcript), ["partial"]);
    assert_eq!(live(&transcript), ["", "retried"]);
}

#[test]
fn shows_a_failed_request_and_an_engine_error() {
    let mut transcript = transcript();
    transcript.apply(&record(RecordBody::RequestOutcome(RequestOutcome {
        op: OP,
        attempt: 1,
        status: RequestStatus::Error,
        error: Some(ErrorInfo {
            class: ErrorClass::Final,
            message: "the endpoint said no".to_owned(),
        }),
        usage: Usage::default(),
        accounting: Accounting::Released,
        cost_usd: Cost::default(),
        stop_reason: None,
    })));
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: "io".to_owned(),
        message: "the disk is full".to_owned(),
        op: None,
    })));
    assert_eq!(
        finished(&mut transcript),
        ["error: the endpoint said no", "", "error: the disk is full"]
    );
}

#[test]
fn notes_how_a_turn_stopped_early() {
    for (reason, note) in [
        (
            TurnEnd::Budget,
            Some("stopped: the session budget is spent"),
        ),
        (
            TurnEnd::MaxSteps,
            Some("stopped: the turn reached its step limit"),
        ),
        (TurnEnd::Interrupted, Some("interrupted")),
        (TurnEnd::Completed, None),
        (TurnEnd::Error, None),
    ] {
        let mut transcript = transcript();
        transcript.apply(&turn_finished(reason));
        assert_eq!(
            finished(&mut transcript),
            Vec::from_iter(note),
            "{reason:?}"
        );
    }
}

#[test]
fn shows_the_source_when_rendering_would_spell_a_known_value() {
    for source in [
        "abcdefgh&#45;1234 here",
        "abcdefgh\\-1234 here",
        "abcd~~efgh~~-1234 here",
        "abcdefgh&#x2D;1234 here",
    ] {
        let rows = streamed([source]);
        assert_eq!(rows, [source], "{source}");
        assert!(rows.iter().all(|row| !row.contains(KEY)));
    }
}

#[test]
fn renders_markdown_when_the_rendered_text_is_clean() {
    assert_eq!(streamed(["a &amp; *b*"]), ["a & b"]);
}

#[test]
fn screens_each_shown_unit_with_its_fixed_wording() {
    let mut transcript = transcript();
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: "io".to_owned(),
        message: format!("saw {KEY}"),
        op: None,
    })));
    transcript.apply(&input(&format!("my {KEY}"), InputState::Immediate));
    assert_eq!(
        finished(&mut transcript),
        [
            "error: saw [REDACTED:credential]",
            "",
            "› my [REDACTED:credential]"
        ]
    );
}

#[test]
fn a_reply_cannot_reach_the_terminal() {
    let rows = streamed(["clear\u{1b}[2J &#27;[31m"]);
    assert_eq!(rows, ["clear\u{FFFD}[2J \u{FFFD}[31m"]);
}
