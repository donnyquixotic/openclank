use std::time::Duration;

use openclank_core::frontend::{Event, EventKind, FALLBACK, Retry, View};
use openclank_core::provider::{ProviderError, UsageSeen};
use openclank_core::record::{
    Appended, Binding, EngineError, ErrorClass, ErrorInfo, Exit, HookRan, HookResult, ModelSet,
    Record, RecordBody, RequestOutcome, RequestStatus, Seq, SessionId, ToolCall, ToolOutcome,
    ToolStatus, Usage,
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
            result: "Exit code 0.\nCargo.toml\nsrc".to_owned(),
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

/// What the attempts failing as `classes` print on standard error.
fn failed_attempts(classes: &[ErrorClass], message: &str) -> String {
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    for (attempt, &class) in (1..).zip(classes) {
        let failed = record(RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(2),
            attempt,
            status: RequestStatus::Error,
            error: Some(ErrorInfo {
                class,
                message: message.to_owned(),
            }),
            usage: Usage::default(),
            cost_usd: None,
            stop_reason: None,
        }));
        text.print(&failed, &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }
    String::from_utf8(err).unwrap()
}

#[test]
fn a_retry_that_fails_the_same_way_is_printed_once() {
    let refused = "couldn't connect to 127.0.0.1:9: nothing is listening there; start the server, or pick another model";
    assert_eq!(
        failed_attempts(&[ErrorClass::Retryable; 3], refused),
        format!("openclank: {refused}\n")
    );
}

#[test]
fn a_refused_or_still_limited_request_prints_no_hint() {
    use ErrorClass::{Limited, Refused, Retryable};
    let said = "the endpoint said no";
    let printed = format!("openclank: {said}\n");
    assert_eq!(failed_attempts(&[Refused], said), printed);
    assert_eq!(
        failed_attempts(&[Retryable, Retryable, Limited], said),
        printed
    );
}

#[test]
fn a_move_to_the_fallback_model_is_said_on_standard_error() {
    let switched = record(RecordBody::Model(ModelSet {
        model: Binding {
            endpoint: "gw".to_owned(),
            model: "spare".to_owned(),
            effort: None,
        },
    }));
    prints_the_move("Switched to gw/spare, your fallback model.", Some(switched));
    prints_the_move(
        "Retrying on gw/spare, your fallback model, for this turn.",
        None,
    );
}

/// Prints the line `moved`, then the `switch` recorded with it: the line
/// alone, on standard error.
fn prints_the_move(moved: &str, switch: Option<Event>) {
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let said = record(RecordBody::Error(EngineError {
        class: FALLBACK.to_owned(),
        message: moved.to_owned(),
    }));
    for event in [Some(said), switch].into_iter().flatten() {
        text.print(&event, &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }
    assert_eq!(out, b"");
    assert_eq!(
        String::from_utf8(err).unwrap(),
        format!("openclank: {moved}\n")
    );
}

/// What `view` prints of a delegation of a long brief that started as
/// `worker-2`, then of one refused at the limit: standard error.
fn delegations(view: View) -> String {
    use openclank_core::record::{Delegated, ToolIntent};
    let brief = "In the repo, add a GET /health route. ".repeat(14);
    let args = serde_json::json!({"agent": "worker", "task": brief});
    let outcome = |op, status, result: &str| {
        record(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(op),
            status,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: result.to_owned(),
            edit: None,
        }))
    };
    let call = |op| {
        record(RecordBody::ToolCall(ToolCall {
            op: Seq(op),
            call_id: format!("call-{op}"),
            tool: "delegate".to_owned(),
            args_display: String::new(),
        }))
    };
    let events = [
        call(3),
        record(RecordBody::ToolIntent(ToolIntent {
            op: Seq(3),
            tool: "delegate".to_owned(),
            args: args.as_object().cloned().unwrap_or_default(),
            sandbox: None,
        })),
        record(RecordBody::Delegated(Delegated {
            op: Seq(3),
            child: SessionId::generate(),
            agent: "worker".to_owned(),
            label: "worker-2".to_owned(),
        })),
        outcome(3, ToolStatus::Ok, "Started worker-2 in the background."),
        call(4),
        outcome(
            4,
            ToolStatus::Error,
            "6 agents are running, the most at once.",
        ),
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
    String::from_utf8(err).unwrap()
}

#[test]
fn a_delegation_prints_one_line_until_verbose_prints_it_whole_with_its_note() {
    for view in [View::Minimal, View::Normal] {
        let printed = delegations(view);
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines.len(), 2, "{printed}");
        assert!(
            lines[0].starts_with("delegate worker: In the repo, add a GET /health route.")
                && lines[0].ends_with('…')
                && lines[0].chars().count() == 80,
            "{printed}"
        );
        assert_eq!(lines[1], "6 agents are running, the most at once.");
    }
    let whole = delegations(View::Verbose);
    let brief = "In the repo, add a GET /health route. ".repeat(14);
    assert!(whole.contains(brief.trim_end()), "{whole}");
    assert!(
        whole.contains("\nStarted worker-2 in the background.\n"),
        "{whole}"
    );
}

#[test]
fn what_a_turn_found_of_skills_and_agents_goes_to_standard_error() {
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let found = EventKind::Found(vec!["skill notes added".to_owned()]);
    text.print(&event(found), &Redactor::new(), &mut out, &mut err)
        .unwrap();
    assert_eq!(out, b"");
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "openclank: skill notes added\n"
    );
}

#[test]
fn each_wait_before_a_retry_is_one_line_on_standard_error() {
    let mut text = Text::new(
        View::Normal,
        Terminals {
            out: false,
            err: false,
        },
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let refused = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    let unavailable = ProviderError::Status {
        code: 503,
        retry_after: None,
        body_excerpt: "said by the endpoint".to_owned(),
        usage: UsageSeen::default(),
    };
    for (delay, attempt, cause) in [(1000, 2, refused), (2100, 3, unavailable)] {
        let retry = Retry {
            delay: Duration::from_millis(delay),
            attempt,
            cause,
        };
        let waits = event(EventKind::Retrying(retry));
        text.print(&waits, &Redactor::new(), &mut out, &mut err)
            .unwrap();
    }
    assert_eq!(out, b"");
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "openclank: couldn't connect · trying again in 1s · attempt 2 of 3\n\
         openclank: error (503) · trying again in 3s · attempt 3 of 3\n"
    );
}
