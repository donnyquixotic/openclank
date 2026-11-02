use serde_json::json;

use super::*;
use crate::provider::{Disposition, PendingUsage, Protocol, RejectReason};
use crate::record::JsonObject;

mod limits;
mod screening;

const KEY: &str = concat!("-----BEGIN ", "PRIVATE KEY-----\nabc");

fn usage(input: u64, output: u64) -> PendingUsage {
    PendingUsage {
        input: Some(input),
        output: Some(output),
        cache_read: None,
        cache_write: None,
    }
}

fn started() -> StreamEvent {
    StreamEvent::Started { response_id: None }
}

fn text(chunk: &str) -> StreamEvent {
    StreamEvent::TextDelta(chunk.to_owned())
}

fn call(index: u32, id: &str) -> StreamEvent {
    StreamEvent::ToolCallStart {
        index,
        id: id.to_owned(),
        name: "shell".to_owned(),
    }
}

fn args(index: u32, chunk: &str) -> StreamEvent {
    StreamEvent::ToolCallArgsDelta {
        index,
        text: chunk.to_owned(),
    }
}

const fn end(index: u32) -> StreamEvent {
    StreamEvent::ToolCallEnd { index }
}

/// The three events a stream ends with.
fn tail(stop: StopReason) -> [StreamEvent; 3] {
    [
        StreamEvent::Stop(stop),
        StreamEvent::Usage {
            usage: usage(10, 2),
            is_final: true,
        },
        StreamEvent::Done,
    ]
}

/// Feeds `events` and ends the stream.
fn run(
    redactor: &Redactor,
    events: impl IntoIterator<Item = StreamEvent>,
) -> (Vec<Shown>, Outcome) {
    let mut assembler = Assembler::new(redactor);
    let mut shown = Vec::new();
    for event in events {
        shown.extend(assembler.push(Ok(event)));
    }
    shown.extend(assembler.end());
    (shown, assembler.finish())
}

fn done(outcome: Outcome) -> Completion {
    match outcome {
        Outcome::Done { completion, .. } => completion,
        Outcome::Failed { error, .. } => panic!("failed: {error:?}"),
    }
}

fn failed(outcome: Outcome) -> (Option<Completion>, ProviderError) {
    match outcome {
        Outcome::Failed { partial, error, .. } => (partial, error),
        Outcome::Done { completion, .. } => panic!("done: {completion:?}"),
    }
}

fn invalid(error: &ProviderError) -> InvalidReason {
    match error {
        ProviderError::InvalidDelivery { reason, .. } => *reason,
        other => panic!("not an invalid delivery: {other:?}"),
    }
}

/// The calls of a completion, as (id, disposition, args).
fn calls(completion: &Completion) -> Vec<(String, Disposition, JsonObject)> {
    completion
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse {
                id,
                disposition,
                args,
                ..
            } => Some((id.clone(), *disposition, args.clone())),
            _ => None,
        })
        .collect()
}

fn object(value: serde_json::Value) -> JsonObject {
    serde_json::from_value(value).unwrap()
}

#[test]
fn text_reasoning_and_interleaved_calls_assemble_in_stream_order() {
    let redactor = Redactor::new();
    let mut events = vec![
        started(),
        StreamEvent::ReasoningDelta("think".to_owned()),
        text("Hello, "),
        text("world"),
        call(0, "a"),
        call(1, "b"),
        args(0, "{\"cmd\":"),
        args(1, "{\"cmd\":\"ls\"}"),
        args(0, "\"pwd\"}"),
        end(1),
        end(0),
    ];
    events.extend(tail(StopReason::ToolUse));
    let (shown, outcome) = run(&redactor, events);
    let completion = done(outcome);
    assert_eq!(
        completion.content[..2],
        [
            ContentBlock::ReasoningSummary {
                text: "think".to_owned()
            },
            ContentBlock::Text {
                text: "Hello, world".to_owned()
            },
        ]
    );
    assert_eq!(
        calls(&completion),
        [
            (
                "a".to_owned(),
                Disposition::Executable,
                object(json!({"cmd": "pwd"}))
            ),
            (
                "b".to_owned(),
                Disposition::Executable,
                object(json!({"cmd": "ls"}))
            ),
        ]
    );
    assert_eq!(completion.stop, Some(StopReason::ToolUse));
    assert!(completion.usage.reported && !completion.partial);
    let streamed: String = shown
        .iter()
        .filter_map(|s| match s {
            Shown::Text(t) => Some(t.as_str()),
            Shown::Reasoning(_) => None,
        })
        .collect();
    assert_eq!(
        streamed, "Hello, world",
        "everything shown is what was kept"
    );
}

#[test]
fn a_secret_split_across_chunks_is_redacted_in_what_is_shown_and_kept() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("hunter2-hunter2").unwrap();
    let mut events = vec![started(), text("the key is hunter2-"), text("hunter2 ok")];
    events.extend(tail(StopReason::End));
    let (shown, outcome) = run(&redactor, events);
    let all: String = shown
        .iter()
        .map(|s| match s {
            Shown::Text(t) | Shown::Reasoning(t) => t.as_str(),
        })
        .collect();
    assert!(!all.contains("hunter2"), "{all}");
    let ContentBlock::Text { text } = &done(outcome).content[0] else {
        panic!("a text block");
    };
    assert_eq!(text, &all);
}

#[test]
fn arguments_that_are_not_an_object_or_carry_a_credential_are_rejected() {
    let redactor = Redactor::new();
    let key = serde_json::to_string(KEY).unwrap();
    let mut events = vec![
        started(),
        call(0, "a"),
        args(0, "{not json"),
        end(0),
        call(1, "b"),
        args(1, "[1, 2]"),
        end(1),
        call(2, "c"),
        args(2, &format!("{{\"k\":{key}}}")),
        end(2),
    ];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let found: Vec<Disposition> = calls(&completion).into_iter().map(|c| c.1).collect();
    assert_eq!(
        found,
        [
            Disposition::NotExecutable(RejectReason::Unparsed),
            Disposition::NotExecutable(RejectReason::Unparsed),
            Disposition::NotExecutable(RejectReason::Credential),
        ]
    );
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(
        !line.contains("abc"),
        "the credential never persists: {line}"
    );
    assert!(calls(&completion).iter().all(|c| c.2.is_empty()));
}

#[test]
fn duplicates_by_index_and_by_id_reject_every_call_involved() {
    let redactor = Redactor::new();
    let mut events = vec![
        started(),
        call(0, "a"),
        args(0, "{}"),
        end(0),
        // The same index again, after it closed, with a new id: it still
        // receives fragments and still ends, rejected.
        call(0, "b"),
        args(0, "{\"x\":1}"),
        end(0),
        // A known id on another index.
        call(1, "c"),
        call(2, "c"),
        args(2, "{}"),
        end(2),
        args(1, "{}"),
        end(1),
        call(3, "d"),
        args(3, "{}"),
        end(3),
    ];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let duplicate = Disposition::NotExecutable(RejectReason::Duplicate);
    let found: Vec<(String, Disposition)> =
        calls(&completion).into_iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(
        found,
        [
            ("a".to_owned(), duplicate),
            ("b".to_owned(), duplicate),
            ("c".to_owned(), duplicate),
            ("c".to_owned(), duplicate),
            ("d".to_owned(), Disposition::Executable),
        ]
    );
}

#[test]
fn an_opaque_block_with_a_credential_is_dropped_and_flagged() {
    let redactor = Redactor::new();
    let mut events = vec![
        started(),
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: json!({"signature": KEY}),
        }),
    ];
    events.extend(tail(StopReason::End));
    let Outcome::Done {
        completion,
        opaque_refused,
        ..
    } = run(&redactor, events).1
    else {
        panic!("done");
    };
    assert!(opaque_refused);
    assert_eq!(completion.content, []);
}

#[test]
fn out_of_order_events_fail_and_keep_what_was_accepted() {
    let redactor = Redactor::new();
    let cases: Vec<(Vec<StreamEvent>, InvalidReason)> = vec![
        (vec![text("early")], InvalidReason::Protocol),
        (vec![started(), args(0, "{}")], InvalidReason::Protocol),
        (vec![started(), end(3)], InvalidReason::Protocol),
        (vec![started(), started()], InvalidReason::Protocol),
        (vec![started(), StreamEvent::Done], InvalidReason::Protocol),
        (
            vec![
                started(),
                text("t"),
                StreamEvent::Stop(StopReason::End),
                StreamEvent::Done,
            ],
            InvalidReason::Protocol,
        ),
        (
            vec![
                started(),
                StreamEvent::Opaque(ContentBlock::Text {
                    text: "not opaque".to_owned(),
                }),
            ],
            InvalidReason::Protocol,
        ),
        (vec![started(), text("t")], InvalidReason::EofBeforeDone),
    ];
    for (events, reason) in cases {
        let (_, error) = failed(run(&redactor, events.clone()).1);
        assert_eq!(invalid(&error), reason, "{events:?}");
    }
    let open_at_stop = [
        started(),
        text("kept"),
        call(0, "a"),
        args(0, "{"),
        StreamEvent::Stop(StopReason::End),
    ];
    let (partial, error) = failed(run(&redactor, open_at_stop).1);
    assert_eq!(
        invalid(&error),
        InvalidReason::Protocol,
        "a stop with a call open"
    );
    let partial = partial.unwrap();
    assert!(partial.partial);
    assert_eq!(
        calls(&partial)[0].1,
        Disposition::NotExecutable(RejectReason::Incomplete)
    );
    assert!(matches!(&partial.content[0], ContentBlock::Text { text } if text == "kept"));
}

#[test]
fn a_stop_then_done_without_final_usage_leaves_usage_unreported() {
    let redactor = Redactor::new();
    let progress = StreamEvent::Usage {
        usage: usage(10, 2),
        is_final: false,
    };
    let no_final = [
        started(),
        text("t"),
        progress,
        StreamEvent::Stop(StopReason::End),
        StreamEvent::Done,
    ];
    let (partial, error) = failed(run(&redactor, no_final).1);
    assert_eq!(invalid(&error), InvalidReason::Protocol);
    assert!(!error.usage().settled().reported);
    assert!(!partial.unwrap().usage.reported, "progress settles nothing");
}

#[test]
fn a_repeated_final_usage_fails_and_the_first_counts() {
    let redactor = Redactor::new();
    let mut events = vec![started(), text("t")];
    events.extend(tail(StopReason::End).into_iter().take(2));
    events.push(StreamEvent::Usage {
        usage: usage(99, 99),
        is_final: true,
    });
    let (_, error) = failed(run(&redactor, events).1);
    assert_eq!(invalid(&error), InvalidReason::Protocol);
    assert_eq!(error.usage().settled().input, 10);
}

#[test]
fn a_final_usage_before_the_stop_is_out_of_order() {
    let redactor = Redactor::new();
    let early = StreamEvent::Usage {
        usage: usage(1, 1),
        is_final: true,
    };
    let (_, error) = failed(run(&redactor, [started(), early]).1);
    assert_eq!(invalid(&error), InvalidReason::Protocol);
}

#[test]
fn data_and_cancellation_after_done_keep_the_completion_final() {
    let redactor = Redactor::new();
    let mut assembler = Assembler::new(&redactor);
    let mut events = vec![started(), text("t")];
    events.extend(tail(StopReason::End));
    for event in events {
        drop(assembler.push(Ok(event)));
    }
    drop(assembler.push(Ok(text("late"))));
    drop(assembler.cancel());
    let Outcome::Done {
        completion,
        after_done,
        ..
    } = assembler.finish()
    else {
        panic!("still done");
    };
    assert_eq!(after_done, Some(InvalidReason::DataAfterDone));
    assert!(completion.usage.reported && !completion.partial);
    assert_eq!(completion.content.len(), 1);
}

#[test]
fn cancellation_and_adapter_errors_keep_the_accepted_content() {
    let redactor = Redactor::new();
    let mut assembler = Assembler::new(&redactor);
    for event in [started(), text("half"), call(0, "a"), args(0, "{\"x\"")] {
        drop(assembler.push(Ok(event)));
    }
    let shown = assembler.cancel();
    assert_eq!(shown, [], "nothing held that was not shown");
    let (partial, error) = failed(assembler.finish());
    assert!(matches!(error, ProviderError::Cancelled { .. }));
    let partial = partial.unwrap();
    assert_eq!(
        calls(&partial)[0].1,
        Disposition::NotExecutable(RejectReason::Incomplete)
    );

    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Err(ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    })));
    let (partial, error) = failed(assembler.finish());
    assert!(partial.is_none(), "nothing was accepted");
    assert!(matches!(error, ProviderError::Transport { .. }));
}
