use openclank_core::frontend::{Event, FALLBACK};
use openclank_core::record::{
    EngineError, ErrorClass, ErrorInfo, FileAtEnd, InputSource, InputState, ModelOutput, Money,
    RecordBody, RequestOutcome, RequestStatus, Seq, Spending, TurnEnd, TurnFiles, TurnFinished,
    Usage, UserInput,
};

use ratatui::style::{Color, Modifier};

use super::Transcript;
use crate::row::Row;
use crate::status::Price;
use crate::testing::{
    OP, delta, draw, record, switched, texts, turn_body, turn_finished, turn_started, written,
};

const NONE: [&str; 0] = [];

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
        source: InputSource::Tui,
        state,
    }))
}

fn transcript() -> Transcript {
    Transcript::default()
}

fn finished(transcript: &mut Transcript) -> Vec<String> {
    texts(
        &transcript
            .take_finished()
            .flatten()
            .cloned()
            .collect::<Vec<_>>(),
        80,
    )
}

fn live(transcript: &Transcript) -> Vec<String> {
    texts(&transcript.live().concat(), 80)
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
    assert_eq!(finished(&mut transcript), ["❯ hello", "  there"]);
    transcript.apply(&delta(1, "answer"));
    transcript.apply(&input("next", InputState::Queued));
    assert_eq!(live(&transcript), ["", "answer", "", "○ next"]);
    transcript.apply(&output(1));
    assert_eq!(finished(&mut transcript), ["", "answer"]);
    transcript.apply(&turn_finished(TurnEnd::Cancelled));
    assert_eq!(
        finished(&mut transcript),
        ["", "● cancelled · $0", "", "❯ next"]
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

/// A failed attempt of the request `OP`, classed `class`.
fn failed_attempt(attempt: u32, class: ErrorClass, message: &str) -> Event {
    record(RecordBody::RequestOutcome(RequestOutcome {
        op: OP,
        attempt,
        status: RequestStatus::Error,
        error: Some(ErrorInfo {
            class,
            message: message.to_owned(),
        }),
        usage: Usage::default(),
        cost_usd: None,
        stop_reason: None,
    }))
}

#[test]
fn shows_a_failed_request_and_an_engine_error() {
    let mut transcript = transcript();
    transcript.apply(&failed_attempt(
        1,
        ErrorClass::Final,
        "the endpoint said no",
    ));
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: "io".to_owned(),
        message: "the disk is full".to_owned(),
    })));
    assert_eq!(
        finished(&mut transcript),
        ["error: the endpoint said no", "", "error: the disk is full"]
    );
}

#[test]
fn a_retry_that_fails_the_same_way_is_shown_once() {
    let mut transcript = transcript();
    let failed = |attempt, message| failed_attempt(attempt, ErrorClass::Retryable, message);
    let refused = "couldn't connect to 127.0.0.1:9: nothing is listening there; start the server, or pick another model";
    transcript.apply(&failed(1, refused));
    transcript.apply(&failed(2, refused));
    transcript.apply(&failed(3, "the endpoint answered 503"));
    assert_eq!(
        finished(&mut transcript),
        [
            "error: couldn't connect to 127.0.0.1:9: nothing is listening there; start the",
            "server, or pick another model",
            "",
            "error: the endpoint answered 503"
        ]
    );
}

#[test]
fn a_refused_or_still_limited_request_hints_at_another_model() {
    use ErrorClass::{Final, Limited, Refused, Retryable, Unsupported};
    let shown = |classes: &[ErrorClass]| {
        let mut transcript = transcript();
        for (attempt, &class) in (1..).zip(classes) {
            transcript.apply(&failed_attempt(attempt, class, "the endpoint said no"));
        }
        transcript.apply(&turn_finished(TurnEnd::Error));
        finished(&mut transcript)
    };
    let hinted = [
        "error: the endpoint said no",
        "/model switches to another model.",
        "● failed · $0",
    ];
    assert_eq!(shown(&[Refused]), hinted);
    assert_eq!(shown(&[Retryable, Retryable, Limited]), hinted);
    for class in [Retryable, Final, Unsupported] {
        assert_eq!(
            shown(&[class]),
            ["error: the endpoint said no", "● failed · $0"],
            "{class:?}"
        );
    }
}

#[test]
fn a_failed_turns_line_starts_its_own_block_when_the_failure_isnt_right_above() {
    use openclank_core::frontend::View::{Normal, Verbose};
    let shown = |view, between: Option<Event>, end| {
        let mut transcript = Transcript::new(view);
        transcript.apply(&turn_started());
        transcript.apply(&failed_attempt(
            1,
            ErrorClass::Final,
            "the endpoint said no",
        ));
        if let Some(between) = between {
            transcript.apply(&between);
        }
        transcript.apply(&turn_finished(end));
        finished(&mut transcript)
    };
    assert_eq!(
        shown(Normal, Some(delta(2, "A reply.")), TurnEnd::Error),
        [
            "error: the endpoint said no",
            "",
            "A reply.",
            "",
            "● failed · $0"
        ]
    );
    assert_eq!(
        shown(Normal, None, TurnEnd::Cancelled),
        ["error: the endpoint said no", "", "● cancelled · $0"]
    );
    // The verbose view's request line stays in the block.
    assert_eq!(
        shown(Verbose, None, TurnEnd::Error),
        [
            "error: the endpoint said no",
            "request · 0 input · 0 output · cache 0 read, 0 written · price unknown",
            "● failed · $0"
        ]
    );
}

#[test]
fn verboses_line_for_a_request_the_fallback_answered_stays_out_of_the_failures_block() {
    let mut transcript = Transcript::new(openclank_core::frontend::View::Verbose);
    transcript.apply(&failed_attempt(1, ErrorClass::Refused, "402 on mine"));
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: FALLBACK.to_owned(),
        message: "Switched.".to_owned(),
    })));
    transcript.apply(&record(RecordBody::RequestOutcome(RequestOutcome {
        op: OP,
        attempt: 1,
        status: RequestStatus::Completed,
        error: None,
        usage: Usage::default(),
        cost_usd: None,
        stop_reason: None,
    })));
    let request = "request · 0 input · 0 output · cache 0 read, 0 written · price unknown";
    assert_eq!(
        finished(&mut transcript),
        ["error: 402 on mine", request, "Switched.", "", request]
    );
}

#[test]
fn a_move_to_the_fallback_shows_dim_in_the_hints_place_until_the_fallback_fails_too() {
    let moved = "Switched to openrouter/fallback, your fallback model; /model switches back.";
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&failed_attempt(1, ErrorClass::Refused, "402 on mine"));
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: FALLBACK.to_owned(),
        message: moved.to_owned(),
    })));
    // The line already says it, so the switch itself adds nothing.
    transcript.apply(&record(switched("fallback")));
    transcript.apply(&failed_attempt(
        1,
        ErrorClass::Refused,
        "402 on the fallback",
    ));
    transcript.apply(&turn_finished(TurnEnd::Error));
    let (rows, buffer) = finished_drawn(&mut transcript);
    assert_eq!(
        rows,
        [
            "error: 402 on mine",
            moved,
            "",
            "error: 402 on the fallback",
            "/model switches to another model.",
            "● failed · $0"
        ]
    );
    assert!(buffer[(0, 1)].modifier.contains(Modifier::DIM));
}

#[test]
fn a_turn_that_alone_runs_on_the_fallback_says_so_dim_and_later_switches_still_show() {
    let moved = "Retrying on openrouter/fallback, your fallback model, for this turn.";
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&failed_attempt(3, ErrorClass::Limited, "429 on mine"));
    transcript.apply(&record(RecordBody::Error(EngineError {
        class: FALLBACK.to_owned(),
        message: moved.to_owned(),
    })));
    transcript.apply(&output(1));
    transcript.apply(&record(switched("other")));
    transcript.apply(&turn_finished(TurnEnd::Completed));
    let (rows, buffer) = finished_drawn(&mut transcript);
    assert_eq!(
        rows,
        [
            "error: 429 on mine",
            moved,
            "",
            "● done · $0",
            "",
            "switched to openrouter/other, from the next turn"
        ]
    );
    assert!(buffer[(0, 1)].modifier.contains(Modifier::DIM));
}

/// What a turn shows as it ends for `reason`, 4m 12s after it started
/// as its records say, having changed `files` files and spent $0.31.
fn turn_end(reason: TurnEnd, files: u64) -> Vec<Row> {
    let mut transcript = transcript();
    transcript.apply(&written("2026-11-23T10:00:00.000Z", turn_body()));
    let files = (0..files)
        .map(|op| FileAtEnd {
            op: Seq(op),
            hash: None,
        })
        .collect();
    transcript.apply(&record(RecordBody::TurnFiles(TurnFiles { turn: 1, files })));
    let mut finished = TurnFinished {
        turn: 1,
        reason,
        steps: 3,
        usage: Usage::default(),
        cost_usd: Spending::default(),
    };
    finished.cost_usd.usd = "0.31".parse().unwrap();
    let end = written(
        "2026-11-23T10:04:12.000Z",
        RecordBody::TurnFinished(finished),
    );
    transcript.apply(&end);
    transcript.take_finished().flatten().cloned().collect()
}

#[test]
fn a_turn_ends_with_how_it_ended_its_time_its_files_and_its_cost_as_a4_draws_it() {
    let shown = |reason, files| texts(&turn_end(reason, files), 80);
    assert_eq!(
        shown(TurnEnd::Completed, 5),
        ["● done · 4m 12s · 5 files changed · $0.31"]
    );
    assert_eq!(
        shown(TurnEnd::Completed, 1),
        ["● done · 4m 12s · 1 file changed · $0.31"]
    );
    assert_eq!(
        shown(TurnEnd::Cancelled, 0),
        ["● cancelled · 4m 12s · $0.31"]
    );
    assert_eq!(shown(TurnEnd::Error, 0), ["● failed · 4m 12s · $0.31"]);
    // Written on resume, so it has no time of its own.
    assert_eq!(shown(TurnEnd::Interrupted, 2), ["interrupted"]);
    let colors = |reason| {
        let buffer = draw(&turn_end(reason, 0), 80);
        (buffer[(0, 0)].fg, buffer[(2, 0)].fg)
    };
    assert_eq!(colors(TurnEnd::Completed), (Color::Green, Color::Reset));
    assert_eq!(colors(TurnEnd::Error), (Color::Red, Color::Red));
    // Its word plain, or red, and its numbers dim.
    let dim = |reason, x| {
        let buffer = draw(&turn_end(reason, 0), 80);
        buffer[(x, 0)].modifier.contains(Modifier::DIM)
    };
    assert!(!dim(TurnEnd::Completed, 2) && dim(TurnEnd::Completed, 9));
    assert!(!dim(TurnEnd::Error, 2) && dim(TurnEnd::Error, 11));
}

#[test]
fn a_resume_says_only_what_was_interrupted() {
    let mut transcript = transcript();
    transcript.apply(&record(RecordBody::Resumed));
    assert_eq!(finished(&mut transcript), NONE);
    transcript.apply(&turn_started());
    transcript.apply(&record(RecordBody::Resumed));
    transcript.apply(&turn_finished(TurnEnd::Interrupted));
    assert_eq!(finished(&mut transcript), ["interrupted"]);
}

#[test]
fn a_turn_on_a_model_on_this_computer_ends_with_its_tokens_not_a_price() {
    let mut transcript = transcript();
    transcript.set_price(Price::Local);
    transcript.apply(&turn_started());
    let ended = TurnFinished {
        turn: 1,
        reason: TurnEnd::Completed,
        steps: 1,
        usage: Usage {
            input: 1_000,
            output: 200,
            cache_read: 21_000,
            cache_write: 0,
        },
        cost_usd: Spending {
            usd: Money::ZERO,
            unpriced: true,
        },
    };
    transcript.apply(&record(RecordBody::TurnFinished(ended)));
    assert_eq!(finished(&mut transcript), ["● done · 22.2k tokens"]);
}

#[test]
fn a_turn_end_in_its_plain_form_is_ascii_and_without_times_it_has_none() {
    crate::mark::use_plain_forms();
    assert_eq!(
        texts(&turn_end(TurnEnd::Completed, 5), 80),
        ["* done | 4m 12s | 5 files changed | $0.31"]
    );
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(finished(&mut transcript), ["* done | $0"]);
}

#[test]
fn a_grapheme_wider_than_any_terminal_stands_in_and_the_transcript_goes_on() {
    let wide = format!("- a{}\n\nafter", "\u{FF9E}".repeat(65_534));
    assert_eq!(streamed([wide.as_str()]), ["• \u{FFFD}", "", "after"]);
}

#[test]
fn renders_markdown() {
    assert_eq!(streamed(["a &amp; *b*"]), ["a & b"]);
}

#[test]
fn a_reply_cannot_reach_the_terminal() {
    let rows = streamed(["clear\u{1b}[2J &#27;[31m"]);
    assert_eq!(rows, ["clear\u{FFFD}[2J \u{FFFD}[31m"]);
}

#[test]
fn an_engine_error_during_a_turn_leaves_the_reply_whole_and_follows_it() {
    let shown = |error: bool| {
        let mut transcript = transcript();
        transcript.apply(&turn_started());
        transcript.apply(&delta(1, "```\nlet a = 1;\n"));
        if error {
            transcript.apply(&record(RecordBody::Error(EngineError {
                class: "model".to_owned(),
                message: "`local/x` is not in the catalog".to_owned(),
            })));
        }
        transcript.apply(&delta(1, "let b = 2;\n```\n"));
        transcript.apply(&output(1));
        transcript.apply(&turn_finished(TurnEnd::Completed));
        finished(&mut transcript)
    };
    let mut expected = shown(false);
    expected.extend([
        String::new(),
        "error: `local/x` is not in the catalog".to_owned(),
    ]);
    assert_eq!(shown(true), expected);
}

fn tool_call(op: u64, tool: &str) -> Event {
    record(RecordBody::ToolCall(openclank_core::record::ToolCall {
        op: Seq(op),
        call_id: format!("call-{op}"),
        tool: tool.to_owned(),
        args_display: String::new(),
    }))
}

fn tool_outcome(op: u64, exit: Option<i32>, result: &str) -> Event {
    use openclank_core::record::{Exit, Seq, ToolOutcome, ToolStatus};
    record(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(op),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: exit.map(Exit::Code),
        duration_ms: 1,
        result: result.to_owned(),
        edit: None,
    }))
}

fn change(op: u64, display: &str) -> Event {
    crate::testing::event(openclank_core::frontend::EventKind::Change {
        op: Seq(op),
        display: display.to_owned(),
    })
}

/// What `view` shows of an allowed edit, then a command, then the todo list.
fn tools_shown(view: openclank_core::frontend::View) -> Vec<String> {
    let mut transcript = Transcript::new(view);
    for event in [
        tool_call(1, "edit"),
        change(1, "edit src/lib.rs (+1 -0)\n@@ -1 +1,2 @@\n a\n+b"),
        tool_outcome(1, None, "Wrote src/lib.rs (4 bytes)."),
        tool_call(2, "shell"),
        change(2, "$ ls"),
        tool_outcome(2, Some(0), "lib.rs"),
        tool_call(3, "todo"),
        crate::testing::todo(3, &[("one", "done")]),
        change(3, "Todo\n[x] one"),
        tool_outcome(3, None, "Todo\n[x] one"),
    ] {
        transcript.apply(&event);
    }
    finished(&mut transcript)
}

#[test]
fn minimal_shows_a_line_per_edit_and_command_and_normal_their_diff_and_output() {
    use openclank_core::frontend::View;
    assert_eq!(
        tools_shown(View::Minimal),
        ["● edit src/lib.rs (+1 -0)", "$ ls (exit 0)",]
    );
    assert_eq!(
        tools_shown(View::Normal),
        [
            "● edit src/lib.rs (+1 -0)",
            "    @@ -1 +1,2 @@",
            "      a",
            "    + b",
            "",
            "$ ls",
            "  └ lib.rs",
            "",
            "Todo",
            "● one",
        ]
    );
    assert_eq!(
        tools_shown(View::Verbose)[..6],
        [
            "● edit src/lib.rs (+1 -0)",
            "    @@ -1 +1,2 @@",
            "      a",
            "    + b",
            "  └ Wrote src/lib.rs (4 bytes).",
            "",
        ]
    );
}

#[test]
fn verbose_streams_the_reasoning_before_the_reply() {
    use openclank_core::frontend::{EventKind, View};
    let reasoning = |text: &str| {
        crate::testing::event(EventKind::ReasoningDelta {
            op: OP,
            attempt: 1,
            text: text.to_owned(),
        })
    };
    let mut transcript = Transcript::new(View::Verbose);
    transcript.apply(&reasoning("Checking the "));
    transcript.apply(&reasoning("tests."));
    assert_eq!(live(&transcript), ["Checking the tests."]);
    assert_eq!(finished(&mut transcript), NONE);
    transcript.apply(&delta(1, "Done."));
    transcript.apply(&output(1));
    assert_eq!(
        finished(&mut transcript),
        ["Checking the tests.", "", "Done."]
    );
    let mut normal = Transcript::new(View::Normal);
    normal.apply(&reasoning("Checking."));
    assert_eq!(live(&normal), NONE);
}

/// The finished rows' text, and the rows drawn at 80 columns.
fn finished_drawn(transcript: &mut Transcript) -> (Vec<String>, ratatui::buffer::Buffer) {
    let rows: Vec<_> = transcript.take_finished().flatten().cloned().collect();
    (texts(&rows, 80), draw(&rows, 80))
}

#[test]
fn a_queued_message_waits_dim_and_reads_as_sent_once_delivered() {
    use openclank_core::record::{InputDelivered, Seq};
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&input("also the changelog", InputState::Queued));
    assert_eq!(live(&transcript), ["○ also the changelog"]);
    let waiting = draw(&transcript.live().concat(), 80);
    assert!(waiting[(2, 0)].modifier.contains(Modifier::DIM));
    transcript.apply(&record(RecordBody::InputDelivered(InputDelivered {
        inputs: vec![Seq(1)],
    })));
    assert_eq!(live(&transcript), NONE);
    assert_eq!(finished(&mut transcript), ["❯ also the changelog"]);
}

#[test]
fn a_command_of_the_sessions_own_is_led_by_its_dollar_in_the_marks_place() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ cargo test"));
    transcript.apply(&tool_outcome(1, Some(0), "ok"));
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(shown, ["$ cargo test", "  └ ok"]);
    assert!(buffer[(0, 0)].modifier.contains(Modifier::BOLD));
    assert!(!buffer[(2, 0)].modifier.contains(Modifier::BOLD));
}

#[test]
fn a_failed_step_ends_with_a_red_line_naming_it() {
    use openclank_core::record::{Exit, Seq, ToolOutcome, ToolStatus};
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ false"));
    transcript.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(1),
        status: ToolStatus::Error,
        reason: None,
        error: None,
        exit: Some(Exit::Code(1)),
        duration_ms: 1,
        result: "exit 1".to_owned(),
        edit: None,
    })));
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(shown, ["$ false", "  └ exit 1", "● $ false failed"]);
    let color = Color::Red;
    assert_eq!(buffer[(0, 2)].fg, color);
    assert_eq!(buffer[(2, 2)].fg, color);
    // What the command printed reads as any output does, dim and upright.
    let output = &buffer[(4, 1)];
    assert_eq!(output.fg, Color::Reset);
    assert!(output.modifier.contains(Modifier::DIM));
    assert!(!output.modifier.contains(Modifier::ITALIC));
    // A step as it starts has no color: scrollback can't turn it red.
    assert_eq!(buffer[(0, 0)].fg, Color::Reset);
}

/// A report's turn in the minimal view, another agent at work, with a reply
/// streamed and held back.
fn holding() -> Transcript {
    let mut transcript = Transcript::new(openclank_core::frontend::View::Minimal);
    transcript.set_agents_working(true);
    transcript.apply(&turn_started());
    transcript.apply(&delta(1, "Checking the other one."));
    assert_eq!(live(&transcript), NONE);
    transcript
}

#[test]
fn a_held_reply_shows_as_its_turn_calls_a_tool_even_one_without_a_line() {
    let mut transcript = holding();
    transcript.apply(&output(1));
    transcript.apply(&tool_call(1, "read"));
    assert_eq!(finished(&mut transcript), ["Checking the other one."]);
}

#[test]
fn a_held_reply_shows_if_the_view_no_longer_folds_it() {
    let mut transcript = holding();
    transcript.set_view(openclank_core::frontend::View::Normal);
    transcript.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(finished(&mut transcript), ["Checking the other one."]);
}

#[test]
fn an_agents_question_shows_after_what_streamed_before_it() {
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&delta(1, "Checking."));
    transcript.request("worker-1: $ make test");
    assert_eq!(
        finished(&mut transcript),
        ["Checking.", "", "● worker-1: $ make test"]
    );
}

#[test]
fn a_held_reply_with_nothing_to_show_isnt_counted() {
    let mut transcript = holding();
    transcript.apply(&delta(2, "\n"));
    transcript.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(transcript.folded, 1);
}

#[test]
fn each_held_reply_counts_though_nothing_came_between_them() {
    let mut transcript = holding();
    transcript.apply(&delta(2, "Still checking."));
    transcript.apply(&turn_finished(TurnEnd::Completed));
    transcript.set_agents_working(false);
    transcript.apply(&turn_started());
    transcript.apply(&turn_finished(TurnEnd::Completed));
    let rows = finished(&mut transcript);
    assert!(rows.concat().contains("+2 replies"), "{rows:?}");
}

#[test]
fn a_held_reply_shows_before_the_failure_that_cut_it_off() {
    let mut transcript = holding();
    transcript.apply(&failed_attempt(1, ErrorClass::Final, "connection reset"));
    transcript.apply(&turn_finished(TurnEnd::Error));
    let rows = finished(&mut transcript);
    assert_eq!(rows[..2], ["Checking the other one.", ""]);
    assert!(rows[2].starts_with("error: "), "{rows:?}");
}

#[test]
fn the_todo_list_marks_each_step_and_says_which_is_working() {
    use ratatui::style::Modifier;
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "todo"));
    transcript.apply(&crate::testing::todo(
        1,
        &[
            ("parse", "done"),
            ("wire", "in_progress"),
            ("test", "pending"),
        ],
    ));
    transcript.apply(&change(1, "Todo\n[x] parse\n[~] wire\n[ ] test"));
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(shown, ["Todo", "● parse", "● wire · working", "○ test"]);
    assert_eq!(buffer[(0, 1)].fg, Color::Green);
    assert!(buffer[(0, 2)].modifier.contains(Modifier::BOLD));
    assert!(buffer[(0, 3)].modifier.contains(Modifier::DIM));
}

#[test]
fn the_plain_forms_change_only_openclanks_own_marks() {
    crate::mark::use_plain_forms();
    let mut transcript = transcript();
    transcript.apply(&input("café ● 日本", InputState::Immediate));
    transcript.apply(&delta(1, "naïve ○ … ·"));
    transcript.apply(&output(1));
    transcript.apply(&tool_call(1, "todo"));
    transcript.apply(&crate::testing::todo(
        1,
        &[
            ("été", "done"),
            ("wire", "in_progress"),
            ("test", "pending"),
        ],
    ));
    transcript.apply(&change(1, "Todo\n[x] été\n[~] wire\n[ ] test"));
    assert_eq!(
        finished(&mut transcript),
        [
            "> café ● 日本",
            "",
            "naïve ○ … ·",
            "",
            "Todo",
            "* été",
            "* wire | working",
            "o test"
        ]
    );
}

#[test]
fn plans_and_inits_prompts_show_as_you_typed_them() {
    let mut transcript = transcript();
    for text in [
        crate::command::plan_prompt("add a command-line entry point"),
        crate::command::init_prompt(""),
        crate::command::init_prompt("mention the tests"),
    ] {
        transcript.apply(&input(&text, InputState::Immediate));
    }

    let shown = finished(&mut transcript).join("\n");

    assert!(
        shown.contains("/plan add a command-line entry point"),
        "{shown}"
    );
    assert!(
        shown.contains("/init\n") || shown.contains("/init "),
        "{shown}"
    );
    assert!(shown.contains("/init mention the tests"), "{shown}");
    assert!(!shown.contains("Plan this task"), "{shown}");
}

#[test]
fn a_turn_that_only_took_in_a_report_ends_quietly_while_an_agent_is_at_work() {
    let ended = |working: bool, called: bool, reason: TurnEnd| {
        let mut transcript = transcript();
        transcript.set_agents_working(working);
        transcript.apply(&turn_started());
        if called {
            transcript.apply(&tool_call(1, "shell"));
        }
        transcript.apply(&turn_finished(reason));
        finished(&mut transcript)
    };
    assert_eq!(ended(true, false, TurnEnd::Completed), NONE);
    assert_eq!(ended(false, false, TurnEnd::Completed), ["● done · $0"]);
    assert_eq!(ended(true, true, TurnEnd::Completed), ["● done · $0"]);
    assert_eq!(ended(true, false, TurnEnd::Error), ["● failed · $0"]);
    assert_eq!(ended(true, false, TurnEnd::Cancelled), ["● cancelled · $0"]);
}

#[test]
fn a_turn_you_started_keeps_its_line_while_an_agent_is_at_work() {
    let mut transcript = transcript();
    transcript.set_agents_working(true);
    transcript.apply(&record(RecordBody::TurnStarted(
        openclank_core::record::TurnStarted {
            turn: 1,
            inputs: vec![Seq(3)],
            mode: openclank_core::record::PermissionMode::Ask,
            model: openclank_core::record::Binding {
                endpoint: "openrouter".to_owned(),
                model: "vendor/model".to_owned(),
                effort: None,
            },
        },
    )));
    transcript.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(finished(&mut transcript), ["● done · $0"]);
}

/// A `delegate` call's intent for `agent` with `task`.
fn delegate(op: u64, task: &str) -> Event {
    let args = serde_json::json!({"agent": "worker", "task": task});
    record(RecordBody::ToolIntent(openclank_core::record::ToolIntent {
        op: Seq(op),
        tool: "delegate".to_owned(),
        args: args.as_object().cloned().unwrap_or_default(),
        sandbox: None,
    }))
}

/// What `view` shows of a delegation of a 500-character brief that started
/// as `worker-2`, and how many rows it takes at 80 columns.
fn delegation_shown(view: openclank_core::frontend::View) -> (Vec<String>, usize) {
    use openclank_core::record::{Delegated, SessionId};
    let mut transcript = Transcript::new(view);
    let brief = "In the repo, add a GET /health route. ".repeat(14);
    transcript.apply(&tool_call(1, "delegate"));
    transcript.apply(&delegate(1, &brief));
    transcript.apply(&record(RecordBody::Delegated(Delegated {
        op: Seq(1),
        child: SessionId::generate(),
        agent: "worker".to_owned(),
        label: "worker-2".to_owned(),
    })));
    transcript.apply(&tool_outcome(
        1,
        None,
        "Started worker-2 in the background. Its report comes as a message when it finishes; go on meanwhile, without waiting or checking for it.",
    ));
    let rows: Vec<Row> = transcript.take_finished().flatten().cloned().collect();
    let lines = crate::screen::fit_unit(&rows, 80).len();
    (texts(&rows, 80), lines)
}

#[test]
fn a_delegation_is_one_named_row_until_verbose_shows_it_whole_with_its_note() {
    use openclank_core::frontend::View;
    for view in [View::Minimal, View::Normal] {
        let (shown, lines) = delegation_shown(view);
        assert_eq!(lines, 1, "{shown:?}");
        assert!(
            shown[0].starts_with("● delegate worker-2: In the repo, add a GET /health route.")
                && shown[0].ends_with('…'),
            "{shown:?}"
        );
    }
    let (shown, lines) = delegation_shown(View::Verbose);
    assert!(lines > 6, "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|line| line.starts_with("  └ Started worker-2")),
        "{shown:?}"
    );
}

#[test]
fn a_commands_short_output_shows_whole_without_how_it_ended() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ python3 -m unittest -q"));
    transcript.apply(&tool_outcome(
        1,
        Some(0),
        "Exit code 0.\n------\nRan 8 tests in 0.000s\n\nOK\n",
    ));
    assert_eq!(
        finished(&mut transcript),
        [
            "$ python3 -m unittest -q",
            "  └ ------",
            "    Ran 8 tests in 0.000s",
            "",
            "    OK"
        ]
    );
}

/// `diff`'s lines as rows.
fn diff(diff: &str) -> Vec<Row> {
    super::diff_rows(diff.lines())
}

#[test]
fn a_hunk_shows_its_signs_in_a_gutter_and_its_code_without_the_indentation_it_shares() {
    let hunk = diff(concat!(
        "@@ -23,4 +23,5 @@\n",
        "         return sum(price_of(sku) for sku in self.lines)\n",
        " \n",
        "     def tax(self) -> int:\n",
        "-        return self.subtotal() * TAX_BPS // 10000\n",
        "+        # Rounded half up.\n",
        "+        return (self.subtotal() * TAX_BPS + 5000) // 10000\n",
        "+\n",
        "     def total(self) -> int:",
    ));
    assert_eq!(
        texts(&hunk, 80),
        [
            "@@ -23,4 +23,5 @@",
            "      return sum(price_of(sku) for sku in self.lines)",
            "  ",
            "  def tax(self) -> int:",
            "-     return self.subtotal() * TAX_BPS // 10000",
            "+     # Rounded half up.",
            "+     return (self.subtotal() * TAX_BPS + 5000) // 10000",
            "+ ",
            "  def total(self) -> int:",
        ]
    );
}

#[test]
fn a_hunk_indented_with_tabs_is_measured_as_drawn() {
    let hunk = diff("@@ -1,2 +1,2 @@\n \tdef tabbed(self):\n-\t\treturn 1\n+\t\treturn 2");
    assert_eq!(
        texts(&hunk, 40),
        [
            "@@ -1,2 +1,2 @@",
            "  def tabbed(self):",
            "-     return 1",
            "+     return 2",
        ]
    );
}

#[test]
fn each_hunk_removes_only_the_indentation_its_own_lines_share() {
    let hunks = diff(concat!(
        "@@ -1 +1 @@\n",
        "-        one\n",
        "+        two\n",
        "@@ -9,2 +9,2 @@\n",
        "-}\n",
        "+    three",
    ));
    assert_eq!(
        texts(&hunks, 40),
        [
            "@@ -1 +1 @@",
            "- one",
            "+ two",
            "@@ -9,2 +9,2 @@",
            "- }",
            "+     three",
        ]
    );
}

#[test]
fn a_context_lines_own_dash_stays_out_of_the_gutter_with_color_and_without() {
    let yaml = "@@ -1,3 +1,3 @@\n   - name: a\n-  - run: x\n+  - run: y";
    let shown = ["  - name: a", "- - run: x", "+ - run: y"];
    assert_eq!(texts(&diff(yaml), 40)[1..], shown);
    crate::mark::use_no_color();
    assert_eq!(texts(&diff(yaml), 40)[1..], shown);
}

#[test]
fn a_deep_hunk_keeps_the_width_for_its_code() {
    let deep = format!(
        "@@ -1,2 +1 @@\n {:28}if ready:\n-{:32}return value + other",
        "", ""
    );
    assert_eq!(
        texts(&diff(&deep), 40)[1..],
        ["  if ready:", "-     return value + other"]
    );
}

#[test]
fn a_diffs_other_lines_are_drawn_as_given() {
    let lines = [
        "old mode 100644",
        "new mode 100755",
        "@@ -1 +1 @@",
        "-    old",
        "+    new",
        "\\ No newline at end of file",
        "[… 3 more lines not shown]",
    ];
    let shown = texts(&diff(&lines.join("\n")), 40);
    assert_eq!(shown[3..5], ["- old", "+ new"]);
    for at in [0, 1, 2, 5, 6] {
        assert_eq!(shown[at], lines[at]);
    }
}

#[test]
fn an_approval_lays_out_an_edits_diff_and_leaves_a_commands_lines_as_they_are() {
    let mut asked = transcript();
    asked.request("worker-1: edit a.rs (+1 -1)\n@@ -1 +1 @@\n-    old\n+    new");
    let rows: Vec<Row> = asked.take_finished().flatten().cloned().collect();
    assert_eq!(texts(&rows, 40)[2..], ["- old", "+ new"]);
    let heredoc = "$ cat <<EOF\n-    foo\n+    bar\nEOF";
    let mut asked = transcript();
    asked.approval(Seq(1), heredoc);
    let rows: Vec<Row> = asked.take_finished().flatten().cloned().collect();
    let as_given: Vec<String> = heredoc.lines().skip(1).map(str::to_owned).collect();
    assert_eq!(texts(&rows, 40)[1..], as_given);
    let buffer = draw(&rows, 40);
    assert!((1..4).all(|y| (0..10).all(|x| buffer[(x, y)].fg == Color::Reset)));
    let mut ran = Transcript::new(openclank_core::frontend::View::Normal);
    for event in [tool_call(1, "shell"), change(1, heredoc)] {
        ran.apply(&event);
    }
    let rows: Vec<Row> = ran.take_finished().flatten().cloned().collect();
    assert_eq!(texts(&rows, 40)[1..], as_given, "in the conversation");
}

#[test]
fn a_wrapped_diff_line_hangs_under_its_code() {
    assert_eq!(texts(&diff("+abcdefghij"), 6), ["+ abcd", "  efgh", "  ij"]);
    assert_eq!(
        texts(&diff("@@ -1 +1 @@\n+    return value + other"), 16),
        ["@@ -1 +1 @@", "+ return value +", "  other"]
    );
}

#[test]
fn a_diff_draws_its_signs_and_lines_in_the_added_and_removed_colors() {
    use crate::theme::{self, Role};
    let rows = diff("@@ -1 +1 @@\n-    old\n+    new");
    let buffer = draw(&rows, 20);
    let removed = theme::style(Role::Removed).fg;
    let added = theme::style(Role::Added).fg;
    assert_eq!(
        (buffer[(0, 1)].symbol(), Some(buffer[(0, 1)].fg)),
        ("-", removed)
    );
    assert_eq!(Some(buffer[(2, 1)].fg), removed, "the line");
    assert_eq!(
        (buffer[(0, 2)].symbol(), Some(buffer[(0, 2)].fg)),
        ("+", added)
    );
    assert_eq!(Some(buffer[(2, 2)].fg), added, "the line");
}

/// The colors of the cells at `added` and `removed` in `row`'s first line,
/// and whether both are bold.
fn counts_drawn(row: &Row, added: u16, removed: u16) -> (Color, Color, bool) {
    use ratatui::style::Modifier;
    let buffer = draw(std::slice::from_ref(row), 80);
    let bold = [added, removed].map(|x| buffer[(x, 0)].modifier.contains(Modifier::BOLD));
    (
        buffer[(added, 0)].fg,
        buffer[(removed, 0)].fg,
        bold == [true; 2],
    )
}

#[test]
fn an_edits_heading_draws_its_counts_in_the_added_and_removed_colors_in_every_view() {
    use crate::theme::{self, Role};
    use openclank_core::frontend::View;
    let colors = |role| theme::style(role).fg.unwrap_or_default();
    let (added, removed) = (colors(Role::Added), colors(Role::Removed));
    let edit = "edit src/lib.rs (+12 -3)\n@@ -1 +1,2 @@\n a\n+b";
    for view in [View::Normal, View::Minimal] {
        let mut transcript = Transcript::new(view);
        for event in [
            tool_call(1, "edit"),
            change(1, edit),
            tool_outcome(1, None, "Wrote."),
        ] {
            transcript.apply(&event);
        }
        let rows: Vec<Row> = transcript.take_finished().flatten().cloned().collect();
        assert_eq!(rows[0].text(), "● edit src/lib.rs (+12 -3)", "{view:?}");
        let (plus, minus, bold) = counts_drawn(&rows[0], 19, 23);
        assert_eq!((plus, minus), (added, removed), "{view:?}");
        assert!(!bold, "only the verb is bold");
        let paren = draw(&rows[0..1], 80)[(18, 0)].fg;
        assert_eq!(paren, Color::Reset, "only the counts are colored");
    }
    let mut asked = transcript();
    asked.request(&format!("worker-1: {edit}"));
    let rows: Vec<Row> = asked.take_finished().flatten().cloned().collect();
    assert_eq!(counts_drawn(&rows[0], 29, 33), (added, removed, false));
}

#[test]
fn a_commands_approval_or_line_ending_like_counts_stays_uncolored() {
    use openclank_core::frontend::View;
    let uncolored = |row: &Row| {
        let buffer = draw(std::slice::from_ref(row), 80);
        (0..40).all(|x| buffer[(x, 0)].fg == Color::Reset)
    };
    for display in ["$ seq +1 -2", "worker-1: $ seq +1 -2"] {
        let mut asked = transcript();
        asked.request(display);
        let rows: Vec<Row> = asked.take_finished().flatten().cloned().collect();
        assert!(rows[0].text().ends_with("seq +1 -2"), "{display}");
        assert!(uncolored(&rows[0]), "{display}");
    }
    let mut ran = Transcript::new(View::Minimal);
    for event in [
        tool_call(1, "shell"),
        change(1, "$ seq +1 -2"),
        tool_outcome(1, Some(0), "1"),
    ] {
        ran.apply(&event);
    }
    let rows: Vec<Row> = ran.take_finished().flatten().cloned().collect();
    assert_eq!(rows[0].text(), "$ seq +1 -2 (exit 0)");
    assert!(uncolored(&rows[0]));
}

#[test]
fn only_counts_ending_the_text_are_colored() {
    use ratatui::style::Style;
    let plain = |text| {
        let pieces = super::counted(text, Style::new());
        pieces
            .iter()
            .all(|(piece, style)| piece.is_empty() || style.fg.is_none())
    };
    assert!(!plain("edit a.rs (+1 -0)"));
    assert!(!plain("src/a.rs  new  +3 -0"));
    for text in [
        "$ ls (exit 0)",
        "write a.rs (new file, 3 lines)",
        "edit a+1 -2.rs (+x -0) failed",
        "a+1 -2",
        "(+1 -)",
    ] {
        assert!(plain(text), "{text}");
    }
}

/// What `view` shows of a command whose approval was answered, which then
/// exited 2.
fn approved_failing(view: openclank_core::frontend::View, command: &str) -> Vec<String> {
    use openclank_core::record::{ApprovalRequested, Exit, ToolOutcome, ToolStatus};
    let mut transcript = Transcript::new(view);
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(1),
        display: format!("$ {command}"),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    transcript.approval(Seq(1), &format!("$ {command}"));
    transcript.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(1),
        status: ToolStatus::Error,
        reason: None,
        error: None,
        exit: Some(Exit::Code(2)),
        duration_ms: 1,
        result: "Exit code 2.\nno rule".to_owned(),
        edit: None,
    })));
    finished(&mut transcript)
}

#[test]
fn an_approved_command_that_fails_at_minimal_ends_with_its_named_failure() {
    use openclank_core::frontend::View;
    assert_eq!(
        approved_failing(View::Minimal, "make"),
        ["$ make", "  └ exit 2", "● $ make failed"]
    );
}

#[test]
fn a_failure_line_is_one_row_whatever_the_command() {
    use openclank_core::frontend::View;
    let command = "cargo test --workspace ".repeat(8);
    let shown = approved_failing(View::Normal, command.trim_end());
    let last = shown.last().unwrap();
    assert!(last.ends_with("… failed"), "{shown:?}");
    assert!(crate::screen::width(last) <= 80, "{last}");
}

/// An approval's request for the call `op`, showing `display`.
fn requested(op: u64, display: &str) -> RecordBody {
    RecordBody::ApprovalRequested(openclank_core::record::ApprovalRequested {
        op: Seq(op),
        display: display.to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })
}

/// How the call `op` ended, as `status` says, returning `result`.
fn ended(op: u64, status: openclank_core::record::ToolStatus, result: &str) -> RecordBody {
    use openclank_core::record::{Exit, ToolOutcome, ToolStatus};
    RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(op),
        status,
        reason: None,
        error: None,
        exit: (status == ToolStatus::Error).then_some(Exit::Code(1)),
        duration_ms: 1,
        result: result.to_owned(),
        edit: None,
    })
}

#[test]
fn a_result_hangs_under_its_call_and_its_folded_rows_line_up() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ seq 6"));
    transcript.apply(&tool_outcome(1, Some(0), "1\n2\n3\n4\n5\n6\n"));
    assert_eq!(
        finished(&mut transcript),
        [
            "$ seq 6",
            "  └ 1",
            "    2",
            "    3",
            "    … +3 lines (ctrl+o to expand)"
        ]
    );
}

#[test]
fn a_result_after_an_agents_request_keeps_its_blank_row_at_the_edge() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ make"));
    transcript.request("worker-1: $ rm -rf target");
    transcript.apply(&tool_outcome(1, Some(0), "built"));
    assert_eq!(
        finished(&mut transcript),
        ["$ make", "", "● worker-1: $ rm -rf target", "", "built"]
    );
}

#[test]
fn a_call_that_timed_out_failed() {
    use openclank_core::record::ToolStatus;
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ sleep 9"));
    transcript.apply(&record(ended(1, ToolStatus::Timeout, "Timed out.")));
    let shown = finished(&mut transcript);
    assert_eq!(shown.last().unwrap(), "● $ sleep 9 failed");
}

#[test]
fn a_call_cancelled_before_it_ran_says_so() {
    use openclank_core::record::ToolStatus;
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "todo"));
    let text = "The call was cancelled.";
    transcript.apply(&record(ended(1, ToolStatus::Cancelled, text)));
    assert_eq!(finished(&mut transcript), [text, "● todo cancelled"]);
}

#[test]
fn a_call_stopped_by_esc_ends_under_it_and_nothing_hangs_under_the_turns_end() {
    use openclank_core::record::ToolStatus;
    let mut stopped = transcript();
    stopped.apply(&turn_started());
    stopped.apply(&tool_call(1, "shell"));
    stopped.apply(&change(1, "$ sleep 9"));
    stopped.apply(&record(ended(1, ToolStatus::Cancelled, "Stopped.")));
    stopped.apply(&turn_finished(TurnEnd::Cancelled));
    let lines = stopped.units().concat();
    let closing = lines.iter().find(|row| row.text().contains("cancelled"));
    let line = closing.unwrap().wrap(80).remove(0);
    assert_eq!(line.spans[0].style, crate::mark::Mark::Stopped.style());
    assert_eq!(line.spans[1].style, crate::mark::Mark::Stopped.style());
    let shown = finished(&mut stopped);
    assert_eq!(
        shown[..3],
        ["$ sleep 9", "  └ Stopped.", "● $ sleep 9 cancelled"]
    );
    assert_eq!(shown[3], "", "{shown:?}");

    // Whatever comes between a call and its result, the result never hangs
    // under it.
    let mut late = transcript();
    late.apply(&tool_call(1, "shell"));
    late.apply(&change(1, "$ sleep 9"));
    late.apply(&turn_finished(TurnEnd::Cancelled));
    late.apply(&record(ended(1, ToolStatus::Cancelled, "Stopped.")));
    let shown = finished(&mut late);
    assert!(
        shown.ends_with(&["", "Stopped.", "● $ sleep 9 cancelled"].map(str::to_owned)),
        "{shown:?}"
    );
}

#[test]
fn a_replayed_session_hangs_results_as_a_live_one_and_never_under_your_message() {
    use openclank_core::record::{Record, SessionId, ToolStatus};
    let replayed = |bodies: Vec<RecordBody>| {
        let mut transcript = transcript();
        for (seq, body) in (1..).zip(bodies) {
            transcript.history(&Record {
                seq: Seq(seq),
                session: SessionId::generate(),
                at: String::new(),
                body,
            });
        }
        finished(&mut transcript)
    };
    let call = |op| {
        RecordBody::ToolCall(openclank_core::record::ToolCall {
            op: Seq(op),
            call_id: format!("call-{op}"),
            tool: "shell".to_owned(),
            args_display: String::new(),
        })
    };
    let message = || {
        RecordBody::UserInput(UserInput {
            text: "run it".to_owned(),
            source: InputSource::Tui,
            state: InputState::Immediate,
        })
    };
    let asked = replayed(vec![
        message(),
        call(2),
        requested(2, "$ make"),
        ended(2, ToolStatus::Error, "no rule"),
    ]);
    let mut live = transcript();
    live.apply(&input("run it", InputState::Immediate));
    live.apply(&tool_call(2, "shell"));
    live.apply(&record(requested(2, "$ make")));
    live.approval(Seq(2), "$ make");
    live.apply(&record(ended(2, ToolStatus::Error, "no rule")));
    assert_eq!(asked, finished(&mut live));
    assert_eq!(asked[2..], ["$ make", "  └ no rule", "● $ make failed"]);
    // A call allowed without asking left no display in the records, so
    // what it returned stands on its own.
    let unasked = replayed(vec![
        message(),
        call(2),
        ended(2, ToolStatus::Error, "no rule"),
    ]);
    assert_eq!(unasked, ["❯ run it", "", "no rule", "● shell failed"]);
}

#[test]
fn a_fresh_transcript_hangs_nothing_under_what_the_last_one_showed() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ make"));
    let mut cleared = transcript.alike();
    cleared.apply(&tool_call(2, "shell"));
    cleared.apply(&record(ended(
        2,
        openclank_core::record::ToolStatus::Error,
        "no rule",
    )));
    assert_eq!(finished(&mut cleared), ["no rule", "● shell failed"]);
}

#[test]
fn your_commands_failed_output_is_dim_but_for_its_first_row_red() {
    use openclank_core::record::{CommandRan, Exit};
    use ratatui::style::Modifier;
    let mut transcript = transcript();
    transcript.apply(&input("!make", InputState::Immediate));
    transcript.apply(&record(RecordBody::CommandRan(CommandRan {
        input: Seq(1),
        exit: Some(Exit::Code(2)),
        text: "Exit code 2.\nno rule\n".to_owned(),
    })));
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(shown, ["❯ !make", "", "Exit code 2.", "no rule"]);
    assert_eq!(buffer[(0, 2)].fg, Color::Red);
    assert_eq!(buffer[(0, 3)].fg, Color::Reset);
    assert!(buffer[(0, 3)].modifier.contains(Modifier::DIM));
}

#[test]
fn a_long_failure_folds_at_three_rows_and_keeps_its_closing_line() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ make"));
    transcript.apply(&record(ended(
        1,
        openclank_core::record::ToolStatus::Error,
        "Exit code 2.\na\nb\nc\nd",
    )));
    assert_eq!(
        finished(&mut transcript),
        [
            "$ make",
            "  └ Exit code 2.",
            "    a",
            "    b",
            "    … +2 lines (ctrl+o to expand)",
            "● $ make failed"
        ]
    );
    transcript.toggle_expanded();
    let whole: Vec<String> = texts(&transcript.units().concat(), 80);
    assert_eq!(whole.last().map(String::as_str), Some("● $ make failed"));
    assert!(whole.contains(&"    d".to_owned()), "{whole:?}");
}

/// A diff of `lines` added lines under one `@@` line, as `view` shows it
/// unasked, and as an approval shows it.
fn diff_of(view: openclank_core::frontend::View, lines: usize) -> (Vec<String>, Vec<String>) {
    let body: Vec<String> = (1..=lines).map(|n| format!("+line {n}")).collect();
    let display = format!(
        "write a.rs (+{lines} -0)\n@@ -0,0 +1,{lines} @@\n{}",
        body.join("\n")
    );
    let mut transcript = Transcript::new(view);
    transcript.apply(&tool_call(1, "write"));
    transcript.apply(&change(1, &display));
    let mut asked = Transcript::new(view);
    asked.apply(&tool_call(1, "write"));
    asked.approval(Seq(1), &display);
    (finished(&mut transcript), finished(&mut asked))
}

#[test]
fn a_diff_folds_after_twenty_rows_in_normal_and_shows_whole_in_verbose_and_an_approval() {
    use openclank_core::frontend::View;
    let (shown, asked) = diff_of(View::Normal, 19);
    assert_eq!(shown.len(), 21, "a heading, @@ and 19 lines: {shown:?}");
    assert_eq!(asked, shown);
    let (shown, asked) = diff_of(View::Normal, 40);
    assert_eq!(shown.len(), 22, "{shown:?}");
    assert_eq!(shown[1], "    @@ -0,0 +1,40 @@");
    assert_eq!(shown[20], "    + line 19");
    assert_eq!(shown[21], "    … +21 lines (ctrl+o to expand)");
    assert_eq!(asked.len(), 42, "an approval is whole");
    let (shown, _) = diff_of(View::Verbose, 40);
    assert_eq!(shown.len(), 42, "verbose is whole");
}

#[test]
fn a_writes_heading_and_diff_hang_as_an_edits_do() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "write"));
    transcript.apply(&change(1, "write a.rs (+1 -1)\n@@ -1 +1 @@\n-old\n+new"));
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(
        shown,
        [
            "● write a.rs (+1 -1)",
            "    @@ -1 +1 @@",
            "    - old",
            "    + new"
        ]
    );
    assert_eq!(buffer[(4, 2)].fg, Color::Red);
    assert_eq!(buffer[(4, 3)].fg, Color::Green);
}

#[test]
fn only_a_calls_verb_is_bold() {
    use ratatui::style::Modifier;
    let bold = |display: &str| {
        let mut asked = transcript();
        asked.request(display);
        let rows: Vec<Row> = asked.take_finished().flatten().cloned().collect();
        let buffer = draw(&rows[..1], 80);
        let width = crate::screen::width(&rows[0].text());
        (2..width)
            .map(|x| buffer[(x, 0)].modifier.contains(Modifier::BOLD))
            .take_while(|&bold| bold)
            .count()
    };
    assert_eq!(bold("edit a.rs (+1 -1)"), 4);
    assert_eq!(bold("$ cargo test"), 0);
    assert_eq!(bold("worker-1: $ rm -rf target"), "worker-1: $".len());
    let mut transcript = transcript();
    transcript.apply(&delegate(1, "Add a route."));
    let rows = transcript.live().concat();
    let buffer = draw(&rows, 80);
    let shown = texts(&rows, 80);
    let verb = "delegate worker:".len();
    assert!(
        shown[0].starts_with("● delegate worker: Add a route."),
        "{shown:?}"
    );
    assert!(
        buffer[(2 + u16::try_from(verb).unwrap() - 1, 0)]
            .modifier
            .contains(Modifier::BOLD)
    );
    assert!(
        !buffer[(2 + u16::try_from(verb).unwrap() + 1, 0)]
            .modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn a_calls_output_is_dim_and_upright_and_a_note_dim_and_italic() {
    use ratatui::style::Modifier;
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ ls"));
    transcript.apply(&tool_outcome(1, Some(0), "a.rs"));
    transcript.notice(&["a note"]);
    let (shown, buffer) = finished_drawn(&mut transcript);
    assert_eq!(shown, ["$ ls", "  └ a.rs", "", "a note"]);
    let output = buffer[(4, 1)].modifier;
    assert!(output.contains(Modifier::DIM) && !output.contains(Modifier::ITALIC));
    let note = buffer[(0, 3)].modifier;
    assert!(note.contains(Modifier::DIM) && note.contains(Modifier::ITALIC));
}

#[test]
fn verboses_request_line_is_a_note_without_a_mark() {
    use openclank_core::frontend::View;
    let mut transcript = Transcript::new(View::Verbose);
    transcript.apply(&record(RecordBody::RequestOutcome(RequestOutcome {
        op: OP,
        attempt: 1,
        status: RequestStatus::Completed,
        usage: Usage {
            input: 1_200,
            output: 300,
            cache_read: 48_210,
            cache_write: 0,
        },
        cost_usd: Some("0.01".parse().unwrap()),
        error: None,
        stop_reason: None,
    })));
    assert_eq!(
        finished(&mut transcript),
        ["request · 1.2k input · 300 output · cache 48.2k read, 0 written · $0.01"]
    );
}

#[test]
fn at_a_phones_width_a_call_its_result_and_a_diff_start_at_the_edge() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "edit"));
    transcript.apply(&change(1, "edit a.rs (+1 -0)\n@@ -1 +1,2 @@\n a\n+b"));
    transcript.apply(&tool_call(2, "shell"));
    transcript.apply(&change(2, "$ ls"));
    transcript.apply(&tool_outcome(2, Some(0), "a.rs"));
    let rows: Vec<Row> = transcript.take_finished().flatten().cloned().collect();
    assert_eq!(
        texts(&rows, 40),
        [
            "● edit a.rs (+1 -0)",
            "@@ -1 +1,2 @@",
            "  a",
            "+ b",
            "",
            "$ ls",
            "a.rs"
        ]
    );
    assert_eq!(texts(&rows, 50)[6], "  └ a.rs");
}

#[test]
fn a_replayed_edit_that_ran_without_asking_still_names_its_file() {
    use openclank_core::record::{Record, SessionId, ToolStatus};
    let mut transcript = transcript();
    for (seq, body) in (1..).zip([
        RecordBody::ToolCall(openclank_core::record::ToolCall {
            op: Seq(1),
            call_id: "call-1".to_owned(),
            tool: "edit".to_owned(),
            args_display: String::new(),
        }),
        ended(1, ToolStatus::Ok, "Wrote src/lib.rs (9 bytes)."),
    ]) {
        transcript.history(&Record {
            seq: Seq(seq),
            session: SessionId::generate(),
            at: String::new(),
            body,
        });
    }
    assert_eq!(finished(&mut transcript), ["Wrote src/lib.rs (9 bytes)."]);
}

#[test]
fn a_result_with_no_text_or_leading_blank_lines_draws_no_lone_corner() {
    use openclank_core::record::ToolStatus;
    let shown = |status, result: &str| {
        let mut transcript = transcript();
        transcript.apply(&tool_call(1, "shell"));
        transcript.apply(&change(1, "$ make"));
        transcript.apply(&record(ended(1, status, result)));
        finished(&mut transcript)
    };
    assert_eq!(shown(ToolStatus::Error, ""), ["$ make", "● $ make failed"]);
    assert_eq!(
        shown(ToolStatus::Error, "\n\nno rule"),
        ["$ make", "", "", "  └ no rule", "● $ make failed"]
    );
}

#[test]
fn a_hung_result_stays_hung_as_ctrl_o_expands_and_collapses_it() {
    let mut transcript = transcript();
    transcript.apply(&tool_call(1, "shell"));
    transcript.apply(&change(1, "$ seq 6"));
    transcript.apply(&tool_outcome(1, Some(0), "1\n2\n3\n4\n5\n6\n"));
    let shown = |transcript: &Transcript| texts(&transcript.units().concat(), 80);
    let collapsed = shown(&transcript);
    assert_eq!(collapsed[..2], ["$ seq 6", "  └ 1"]);
    transcript.toggle_expanded();
    let whole = shown(&transcript);
    assert_eq!(whole.len(), 7, "{whole:?}");
    assert_eq!(whole[..2], ["$ seq 6", "  └ 1"]);
    assert_eq!(whole[6], "    6");
    transcript.toggle_expanded();
    assert_eq!(shown(&transcript), collapsed);
}

/// Draws in the dark theme, chosen rather than read from the terminal.
fn dark() {
    use crate::theme::{self, Overrides, Theme};
    theme::use_theme(Theme::Dark, Overrides::new());
}

#[test]
fn a_sent_message_is_painted_with_a_row_above_and_below_in_place_of_blank_rows() {
    dark();
    let mut transcript = transcript();
    transcript.notice(&["before"]);
    transcript.apply(&input("hi\nthere", InputState::Immediate));
    transcript.notice(&["after"]);
    let rows: Vec<Row> = transcript.take_finished().flatten().cloned().collect();
    let shown: Vec<String> = texts(&rows, 20)
        .iter()
        .map(|line| line.trim_end().to_owned())
        .collect();
    assert_eq!(shown, ["before", "", "❯ hi", "  there", "", "after"]);
    let buffer = draw(&rows, 20);
    let painted = |y| (0..20).all(|x| buffer[(x, y)].bg != Color::Reset);
    assert_eq!(
        (0..6).map(painted).collect::<Vec<_>>(),
        [false, true, true, true, true, false]
    );
}

#[test]
fn a_queued_message_is_unpainted_until_it_is_sent() {
    dark();
    let mut transcript = transcript();
    transcript.apply(&turn_started());
    transcript.apply(&input("later", InputState::Queued));
    let waiting = transcript.live().concat();
    let buffer = draw(&waiting, 20);
    assert!(buffer.content.iter().all(|cell| cell.bg == Color::Reset));
    transcript.apply(&turn_finished(TurnEnd::Completed));
    let rows: Vec<Row> = transcript.take_finished().flatten().cloned().collect();
    let buffer = draw(&rows, 20);
    assert!(buffer.content.iter().any(|cell| cell.bg != Color::Reset));
}

#[test]
fn without_a_painted_background_a_message_keeps_its_blank_rows() {
    let mut transcript = transcript();
    transcript.notice(&["before"]);
    transcript.apply(&input("hi", InputState::Immediate));
    transcript.notice(&["after"]);
    assert_eq!(
        finished(&mut transcript),
        ["before", "", "❯ hi", "", "after"]
    );
}
