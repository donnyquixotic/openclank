use oclank_core::frontend::Event;
use oclank_core::record::{
    EngineError, ErrorClass, ErrorInfo, InputSource, InputState, ModelOutput, RecordBody,
    RequestOutcome, RequestStatus, TurnEnd, Usage, UserInput,
};

use super::Transcript;
use crate::testing::{OP, delta, record, texts, turn_finished, turn_started};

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
            .iter()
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
        cost_usd: None,
        stop_reason: None,
    })));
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
fn notes_how_a_turn_stopped_early() {
    for (reason, note) in [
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
    record(RecordBody::ToolCall(oclank_core::record::ToolCall {
        op: oclank_core::record::Seq(op),
        call_id: format!("call-{op}"),
        tool: tool.to_owned(),
        args_display: String::new(),
    }))
}

fn tool_outcome(op: u64, exit: Option<i32>, result: &str) -> Event {
    use oclank_core::record::{Exit, Seq, ToolOutcome, ToolStatus};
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
    crate::testing::event(oclank_core::frontend::EventKind::Change {
        op: oclank_core::record::Seq(op),
        display: display.to_owned(),
    })
}

/// What `view` shows of an allowed edit, then a command, then the todo list.
fn tools_shown(view: oclank_core::frontend::View) -> Vec<String> {
    let mut transcript = Transcript::new(view);
    for event in [
        tool_call(1, "edit"),
        change(1, "edit src/lib.rs (+1 -0)\n@@ -1 +1,2 @@\n a\n+b"),
        tool_outcome(1, None, "Wrote src/lib.rs (4 bytes)."),
        tool_call(2, "shell"),
        change(2, "$ ls"),
        tool_outcome(2, Some(0), "lib.rs"),
        tool_call(3, "todo"),
        change(3, "Todo\n[x] one"),
        tool_outcome(3, None, "Todo\n[x] one"),
    ] {
        transcript.apply(&event);
    }
    finished(&mut transcript)
}

#[test]
fn minimal_shows_a_line_per_edit_and_command_and_normal_their_diff_and_output() {
    use oclank_core::frontend::View;
    assert_eq!(
        tools_shown(View::Minimal),
        [
            "edit src/lib.rs (+1 -0)",
            "",
            "$ ls (exit 0)",
            "",
            "Todo",
            "[x] one",
        ]
    );
    assert_eq!(
        tools_shown(View::Normal),
        [
            "edit src/lib.rs (+1 -0)",
            "@@ -1 +1,2 @@",
            " a",
            "+b",
            "",
            "Wrote src/lib.rs (4 bytes).",
            "",
            "$ ls",
            "",
            "lib.rs",
            "",
            "Todo",
            "[x] one",
        ]
    );
}

#[test]
fn verbose_streams_the_reasoning_before_the_reply() {
    use oclank_core::frontend::{EventKind, View};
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
