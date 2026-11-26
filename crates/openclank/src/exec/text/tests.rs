use openclank_core::frontend::{Event, EventKind, View};
use openclank_core::record::{
    Appended, Exit, Record, RecordBody, Seq, SessionId, ToolCall, ToolOutcome, ToolStatus,
};
use openclank_core::redact::Redactor;

use super::{Terminals, Text};

fn event(kind: EventKind) -> Event {
    Event {
        session: SessionId::generate(),
        kind,
    }
}

fn record(body: RecordBody) -> Event {
    event(EventKind::Record(Box::new(Appended {
        line: String::new(),
        record: Record {
            seq: Seq(1),
            session: SessionId::generate(),
            at: String::new(),
            body,
        },
    })))
}

/// What `view` prints of a turn that reasons, runs a command and answers:
/// standard output, then standard error.
fn printed(view: View) -> (String, String) {
    let events = [
        event(EventKind::ReasoningDelta {
            op: Seq(2),
            attempt: 1,
            text: "Listing first.".to_owned(),
        }),
        record(RecordBody::ToolCall(ToolCall {
            op: Seq(3),
            call_id: "call".to_owned(),
            tool: "shell".to_owned(),
            args_display: String::new(),
        })),
        event(EventKind::Change {
            op: Seq(3),
            display: "$ ls".to_owned(),
        }),
        record(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(3),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: Some(Exit::Code(0)),
            duration_ms: 1,
            result: "Cargo.toml\nsrc".to_owned(),
            edit: None,
        })),
        event(EventKind::TextDelta {
            op: Seq(4),
            attempt: 1,
            text: "Two entries.".to_owned(),
        }),
    ];
    let mut text = Text::new(
        view,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    for event in &events {
        text.print(event, &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }
    (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn the_answer_goes_to_standard_output_and_the_view_to_standard_error() {
    let answer = "Two entries.".to_owned();
    assert_eq!(
        printed(View::Minimal),
        (answer.clone(), "$ ls (exit 0)\n".to_owned())
    );
    assert_eq!(
        printed(View::Normal),
        (answer.clone(), "$ ls\nCargo.toml\nsrc\n".to_owned())
    );
    assert_eq!(
        printed(View::Verbose),
        (answer, "Listing first.\n$ ls\nCargo.toml\nsrc\n".to_owned())
    );
}

#[test]
fn a_terminal_shows_control_characters_as_placeholders_and_a_pipe_as_written() {
    let printed = |terminal: bool| {
        let mut text = Text::new(
            View::Normal,
            Terminals {
                out: terminal,
                err: terminal,
            },
        );
        let (mut out, mut err) = (Vec::new(), Vec::new());
        for event in [
            record(RecordBody::ToolCall(ToolCall {
                op: Seq(3),
                call_id: "call".to_owned(),
                tool: "shell".to_owned(),
                args_display: String::new(),
            })),
            record(RecordBody::ToolOutcome(ToolOutcome {
                op: Seq(3),
                status: ToolStatus::Ok,
                reason: None,
                error: None,
                exit: Some(Exit::Code(0)),
                duration_ms: 1,
                result: "\u{1b}[2Jcleared".to_owned(),
                edit: None,
            })),
            event(EventKind::TextDelta {
                op: Seq(4),
                attempt: 1,
                text: "Done.\u{7}\n".to_owned(),
            }),
        ] {
            text.print(&event, &Redactor::new(), &mut out, &mut err)
                .unwrap();
        }
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    assert_eq!(
        printed(true),
        (
            "Done.\u{FFFD}\n".to_owned(),
            "\u{FFFD}[2Jcleared\n".to_owned()
        )
    );
    assert_eq!(
        printed(false),
        ("Done.\u{7}\n".to_owned(), "\u{1b}[2Jcleared\n".to_owned())
    );
}
