//! Every record written from a completion at the assembler's bounds fits its
//! line, so the writer stays usable and the attempt is settled.

use super::*;
use crate::provider::{Protocol, StopReason, StreamEvent};
use crate::record::{MAX_LINE_BYTES, StoredBlock};
use fake::final_usage;

/// The worst `model_output` line the record bound allows.
const WORST_OUTPUT_LINE: usize = 200_640;

/// A response made of `events` between its start and its end.
fn response(events: Vec<StreamEvent>, stop: StopReason) -> Vec<Scripted> {
    let mut script = vec![Scripted::Yield(Ok(StreamEvent::Started {
        response_id: None,
    }))];
    script.extend(events.into_iter().map(|event| Scripted::Yield(Ok(event))));
    script.push(Scripted::Yield(Ok(StreamEvent::Stop(stop))));
    script.push(final_usage(30));
    script.push(Scripted::Yield(Ok(StreamEvent::Done)));
    script
}

/// 32 calls, each with the `id`, `name` and argument text given.
fn calls_of(id: impl Fn(u32) -> String, name: &str, args: &str) -> Vec<StreamEvent> {
    (0_u32..32)
        .flat_map(|index| {
            [
                StreamEvent::ToolCallStart {
                    index,
                    id: id(index),
                    name: name.to_owned(),
                },
                StreamEvent::ToolCallArgsDelta {
                    index,
                    text: args.to_owned(),
                },
                StreamEvent::ToolCallEnd { index },
            ]
        })
        .collect()
}

fn output_line(h: &Harness) -> String {
    h.lines()
        .into_iter()
        .find(|line| line.contains(r#""type":"model_output""#))
        .unwrap()
}

fn assert_every_line_fits(h: &Harness) {
    for line in h.lines() {
        assert!(
            line.len() < MAX_LINE_BYTES,
            "a line of {} bytes",
            line.len()
        );
    }
}

#[test]
fn thirty_two_displays_of_quotation_marks_are_written_and_settled() {
    let quotes = "\"".repeat(4096);
    let script = response(
        calls_of(|index| format!("c{index}"), "read", &quotes),
        StopReason::ToolUse,
    );
    let mut h = harness(vec![script, reply("Sorry.")]);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert!(finished.usage.reported);
    assert_every_line_fits(&h);
    let shown = "\"".repeat(2048);
    let records = h.records();
    let output = records.iter().find_map(|record| match &record.body {
        RecordBody::ModelOutput(output) => Some((record.redacted, output)),
        _ => None,
    });
    let (redacted, output) = output.unwrap();
    assert!(!redacted, "the writer's redaction changed no display");
    for block in &output.content {
        let StoredBlock::ToolUse { display, .. } = block else {
            panic!("only calls were sent");
        };
        assert_eq!(display.as_deref(), Some(shown.as_str()));
    }
    let shown_in_calls = records
        .iter()
        .filter(|record| matches!(&record.body, RecordBody::ToolCall(call) if call.args_display == shown))
        .count();
    assert_eq!(shown_in_calls, 32);
}

#[test]
fn the_worst_completion_at_every_bound_writes_within_its_figure() {
    // Ids and names of 256 bytes encoded, displays of 4,092, and 224
    // opaque blocks each past the inline bound, so every one spills.
    let id = |index: u32| format!("{index:02}{}", "\"".repeat(127));
    let mut events = calls_of(id, &"\"".repeat(128), &"\u{1}".repeat(682));
    let state = "x".repeat(66_000);
    events.extend((0..224).map(|_| {
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: json!(state),
        })
    }));
    let mut h = harness(vec![response(events, StopReason::ToolUse), reply("Done.")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    let line = output_line(&h);
    assert!(line.len() <= WORST_OUTPUT_LINE, "{} bytes", line.len());
    assert_every_line_fits(&h);
}

#[test]
fn the_worst_completion_with_text_runs_in_place_of_opaque_blocks_fits() {
    // Within the 1 MiB text bound, each run escaped six-fold on the line.
    let id = |index: u32| format!("{index:02}{}", "\"".repeat(127));
    let mut events = calls_of(id, &"\"".repeat(128), &"\u{1}".repeat(682));
    let run = "\u{1}".repeat(4600);
    events.extend((0..224).map(|n| {
        if n % 2 == 0 {
            StreamEvent::TextDelta(run.clone())
        } else {
            StreamEvent::ReasoningDelta(run.clone())
        }
    }));
    let mut h = harness(vec![response(events, StopReason::ToolUse), reply("Done.")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    // The writer spills largest-first only until the line fits, so runs it
    // leaves inline can take the line past the all-spilled figure.
    assert_every_line_fits(&h);
}

/// What a request outcome records as the error's message.
fn error_message(h: &Harness) -> String {
    h.bodies()
        .into_iter()
        .find_map(|body| match body {
            RecordBody::RequestOutcome(outcome) => outcome.error.map(|error| error.message),
            _ => None,
        })
        .unwrap()
}

fn failing_with(reason: String) -> Harness {
    let error = crate::provider::ProviderError::Transport {
        reason,
        usage: crate::provider::UsageSeen::default(),
    };
    // A transport failure is retried, so each attempt fails alike.
    let failures = (0..3).map(|_| fake::failing(error.clone())).collect();
    let mut h = harness(failures);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_every_line_fits(&h);
    h
}

#[test]
fn an_error_message_of_quotation_marks_is_cut_and_fits_its_line() {
    let h = failing_with("\"".repeat(5 * 1024));
    assert_eq!(error_message(&h).len(), 4 * 1024);
}

#[test]
fn an_error_message_whose_cut_reads_as_a_credential_is_withheld_whole() {
    let redactor = Redactor::new();
    for key in ["password", "api\\u005fkey"] {
        // Whole, the quoted value holds a space and closes, so it is no
        // assignment; cut before its closing quote, it reads as a bare one.
        let reason = format!("{key}=\"{} {}\"", "k".repeat(20), "y".repeat(5 * 1024));
        assert!(!redactor.finds_credential(&reason));
        let h = failing_with(reason);
        assert_eq!(error_message(&h), "[withheld: it carried a credential]");
        assert!(h.lines().iter().all(|line| !line.contains(&"k".repeat(20))));
    }
}
