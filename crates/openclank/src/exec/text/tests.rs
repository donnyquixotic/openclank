use openclank_core::frontend::{Event, EventKind, View};
use openclank_core::record::{
    Appended, ErrorClass, ErrorInfo, Exit, HookRan, HookResult, Record, RecordBody, RequestOutcome,
    RequestStatus, Seq, SessionId, ToolCall, ToolOutcome, ToolStatus, Usage,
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

/// One place both streams are written to, as when they're piped together.
#[derive(Clone, Default)]
struct Joined(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl std::io::Write for Joined {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_line_on_standard_error_starts_on_its_own_after_the_answer_so_far() {
    let joined = Joined::default();
    let (mut out, mut err) = (joined.clone(), joined.clone());
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let stop = record(RecordBody::HookRan(HookRan {
        op: None,
        event: "Stop".to_owned(),
        command: "check".to_owned(),
        result: HookResult::Continued {
            reason: "lint first".to_owned(),
        },
        duration_ms: 1,
    }));
    let answer = |words: &str| {
        event(EventKind::TextDelta {
            op: Seq(4),
            attempt: 1,
            text: words.to_owned(),
        })
    };

    for event in [answer("say fix and I'll do it."), stop, answer("Done.")] {
        text.print(&event, &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }

    assert_eq!(
        String::from_utf8(joined.0.take()).unwrap(),
        "say fix and I'll do it.\nopenclank: Stop hook `check`: lint first\nDone."
    );
}

#[test]
fn a_retry_that_fails_the_same_way_is_printed_once() {
    let failed = |attempt| {
        record(RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(2),
            attempt,
            status: RequestStatus::Error,
            error: Some(ErrorInfo {
                class: ErrorClass::Retryable,
                message: "couldn't connect to 127.0.0.1:9: connection refused".to_owned(),
            }),
            usage: Usage::default(),
            cost_usd: None,
            stop_reason: None,
        }))
    };
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    for attempt in 1..=3 {
        text.print(&failed(attempt), &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "openclank: couldn't connect to 127.0.0.1:9: connection refused\n"
    );
}
