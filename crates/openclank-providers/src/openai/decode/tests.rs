use openclank_core::provider::{
    Assembler, ContentBlock, Disposition, Outcome, Prices, ProviderError, RejectReason,
};
use openclank_core::redact::Redactor;
use serde_json::{Value, json};

use super::*;
use crate::sse::Framer;

fn chunk(value: &Value) -> Frame {
    Frame::Data(value.to_string())
}

fn delta(delta: &Value) -> Frame {
    chunk(&json!({"id": "resp-1", "choices": [{"index": 0, "delta": delta}]}))
}

fn finish(reason: &str) -> Frame {
    chunk(&json!({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]}))
}

fn usage(usage: &Value) -> Frame {
    chunk(&json!({"choices": [], "usage": usage}))
}

fn calls(calls: &Value) -> Frame {
    delta(&json!({ "tool_calls": calls }))
}

fn decode_with(
    field: ReasoningField,
    frames: Vec<Frame>,
) -> Result<Vec<StreamEvent>, InvalidReason> {
    let mut decoder = Decoder::new(field);
    let mut events = Vec::new();
    for frame in frames {
        events.extend(decoder.frame(frame).map_err(Broken::invalid)?);
    }
    decoder.end()?;
    Ok(events)
}

fn decode(frames: Vec<Frame>) -> Result<Vec<StreamEvent>, InvalidReason> {
    decode_with(ReasoningField::None, frames)
}

fn reported(input: u64, output: u64, cached: u64) -> PendingUsage {
    PendingUsage {
        input: Some(input),
        output: Some(output),
        cache_read: Some(cached),
        cache_write: Some(0),
    }
}

fn text(text: &str) -> StreamEvent {
    StreamEvent::TextDelta(text.to_owned())
}

fn start(index: u32, id: &str, name: &str) -> StreamEvent {
    StreamEvent::ToolCallStart {
        index,
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

fn args(index: u32, text: &str) -> StreamEvent {
    StreamEvent::ToolCallArgsDelta {
        index,
        text: text.to_owned(),
    }
}

/// The terminal sequence with `usage` as the final counts.
fn tail(stop: StopReason, usage: PendingUsage) -> [StreamEvent; 3] {
    [
        StreamEvent::Stop(stop),
        StreamEvent::Usage {
            usage,
            is_final: true,
        },
        StreamEvent::Done,
    ]
}

#[test]
fn an_ordinary_stream_is_text_then_the_terminal_sequence() {
    let usage_json = json!({"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13});
    let events = decode(vec![
        delta(&json!({"role": "assistant", "content": ""})),
        delta(&json!({"content": "Good "})),
        delta(&json!({"content": "day"})),
        finish("stop"),
        usage(&usage_json),
        Frame::Done,
    ])
    .unwrap();
    let mut expected = vec![
        StreamEvent::Started {
            response_id: Some("resp-1".to_owned()),
        },
        text("Good "),
        text("day"),
        StreamEvent::Usage {
            usage: reported(10, 3, 0),
            is_final: false,
        },
    ];
    expected.extend(tail(StopReason::End, reported(10, 3, 0)));
    assert_eq!(events, expected);
}

#[test]
fn fields_sent_as_null_read_as_left_out() {
    let usage_json = json!({"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13});
    let events = decode(vec![
        delta(&json!({"content": "Good ", "tool_calls": null})),
        chunk(&json!({"choices": [{"delta": null}]})),
        delta(&json!({"tool_calls": [{"index": null, "id": "call-1", "function": {"name": "read", "arguments": null}}]})),
        delta(&json!({"tool_calls": [{"index": 0, "function": null}]})),
        finish("tool_calls"),
        usage(&usage_json),
        Frame::Done,
    ])
    .unwrap();
    assert!(events.contains(&text("Good ")), "{events:?}");
    assert!(events.contains(&start(0, "call-1", "read")), "{events:?}");
}

#[test]
fn calls_interleave_by_index_and_end_in_index_order_at_the_finish() {
    let events = decode(vec![
        calls(
            &json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{\"pa"}}]),
        ),
        calls(&json!([{"index": 1, "id": "b", "function": {"name": "list", "arguments": "{}"}}])),
        calls(&json!([{"index": 0, "function": {"arguments": "th\":1}"}}])),
        finish("tool_calls"),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events[1..8],
        [
            start(0, "a", "read"),
            args(0, "{\"pa"),
            start(1, "b", "list"),
            args(1, "{}"),
            args(0, "th\":1}"),
            StreamEvent::ToolCallEnd { index: 0 },
            StreamEvent::ToolCallEnd { index: 1 },
        ]
    );
    assert_eq!(events[8], StreamEvent::Stop(StopReason::ToolUse));
}

#[test]
fn a_call_starts_once_it_has_an_id_and_a_name_with_what_waited() {
    let events = decode(vec![
        calls(&json!([{"index": 0, "id": "a", "function": {"arguments": "{\"x\""}}])),
        calls(&json!([{"index": 0, "function": {"name": "read", "arguments": ":1}"}}])),
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read"}}])),
        finish("tool_calls"),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events[1..5],
        [
            start(0, "a", "read"),
            args(0, "{\"x\""),
            args(0, ":1}"),
            StreamEvent::ToolCallEnd { index: 0 },
        ]
    );
}

#[test]
fn a_call_that_never_names_itself_breaks_the_protocol() {
    let unnamed = calls(&json!([{"index": 0, "id": "a", "function": {"arguments": "{}"}}]));
    assert_eq!(
        decode(vec![unnamed, finish("tool_calls"), Frame::Done]),
        Err(InvalidReason::Protocol)
    );
    let waiting = "x".repeat(MAX_ARGS_BYTES + 1);
    let oversized = calls(&json!([{"index": 0, "function": {"arguments": waiting}}]));
    assert_eq!(decode(vec![oversized]), Err(InvalidReason::Oversized));
}

/// Runs `frames` through the decoder and the engine's assembler.
fn assembled(frames: Vec<Frame>) -> Outcome {
    let redactor = Redactor::new();
    let mut assembler = Assembler::new(&redactor);
    let mut decoder = Decoder::new(ReasoningField::None);
    for frame in frames {
        match decoder.frame(frame) {
            Ok(events) => events
                .into_iter()
                .for_each(|event| drop(assembler.push(Ok(event)))),
            Err(broken) => {
                let (reason, usage) = (broken.invalid(), decoder.usage_seen());
                drop(assembler.push(Err(ProviderError::InvalidDelivery { reason, usage })));
            }
        }
    }
    assembler.finish()
}

fn dispositions(outcome: Outcome) -> Vec<Disposition> {
    let Outcome::Done { completion, .. } = outcome else {
        panic!("the stream failed");
    };
    completion
        .content
        .into_iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { disposition, .. } => Some(disposition),
            _ => None,
        })
        .collect()
}

#[test]
fn a_changed_identity_starts_the_index_again_and_the_assembler_rejects_both() {
    let duplicate = Disposition::NotExecutable(RejectReason::Duplicate);
    let outcome = assembled(vec![
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{}"}}])),
        calls(&json!([{"index": 0, "id": "b"}])),
        finish("tool_calls"),
        usage(&json!({"prompt_tokens": 1, "completion_tokens": 1})),
        Frame::Done,
    ]);
    assert_eq!(dispositions(outcome), [duplicate, duplicate]);
    // Repeating the same identity starts nothing new.
    let outcome = assembled(vec![
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{"}}])),
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "}"}}])),
        finish("tool_calls"),
        usage(&json!({"prompt_tokens": 1, "completion_tokens": 1})),
        Frame::Done,
    ]);
    assert_eq!(dispositions(outcome), [Disposition::Executable]);
}

#[test]
fn a_refusal_is_shown_as_text_and_stops_as_a_refusal() {
    let events = decode(vec![
        delta(&json!({"refusal": "I can"})),
        delta(&json!({"refusal": "not help."})),
        finish("stop"),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(events[1..3], [text("I can"), text("not help.")]);
    assert_eq!(events[3], StreamEvent::Stop(StopReason::Refusal));
    let events = decode(vec![
        delta(&json!({"refusal": ""})),
        finish("stop"),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(events[1], StreamEvent::Stop(StopReason::Refusal));
}

#[test]
fn a_refusal_that_ends_without_a_finish_still_stops_as_a_refusal() {
    let events = decode(vec![delta(&json!({"refusal": "No."})), Frame::Done]).unwrap();
    assert_eq!(events[1], text("No."));
    assert_eq!(events[2], StreamEvent::Stop(StopReason::Refusal));
}

#[test]
fn a_chunk_in_array_form_reads_its_missing_fields_as_absent() {
    // Serde reads a struct from a JSON array too; absent trailing elements
    // take their defaults only where the field says so.
    let events = decode(vec![Frame::Data("[]".to_owned()), Frame::Done]).unwrap();
    assert_eq!(events[0], StreamEvent::Started { response_id: None });
}

#[test]
fn finish_reasons_map_and_an_empty_one_is_none() {
    for (reason, stop) in [
        ("stop", StopReason::End),
        ("length", StopReason::MaxTokens),
        ("content_filter", StopReason::ContentFilter),
        ("tool_calls", StopReason::ToolUse),
        (
            "function_call",
            StopReason::Other("function_call".to_owned()),
        ),
    ] {
        let events = decode(vec![finish(reason), Frame::Done]).unwrap();
        assert_eq!(events[1], StreamEvent::Stop(stop), "{reason}");
    }
    let events = decode(vec![finish(""), Frame::Done]).unwrap();
    assert_eq!(
        events[1],
        StreamEvent::Stop(StopReason::Other("unspecified".to_owned()))
    );
}

#[test]
fn a_different_finish_reason_or_content_after_one_breaks_the_protocol() {
    for second in [
        finish("length"),
        finish("tool_calls"),
        delta(&json!({"content": "more"})),
        delta(&json!({"refusal": ""})),
    ] {
        assert_eq!(
            decode(vec![finish("stop"), second, Frame::Done]),
            Err(InvalidReason::Protocol)
        );
    }
    // The usage chunk after the finish reason is the protocol's own order.
    let usage_json = json!({"prompt_tokens": 1, "completion_tokens": 1});
    assert!(decode(vec![finish("stop"), usage(&usage_json), Frame::Done]).is_ok());
}

#[test]
fn the_same_finish_reason_carrying_anything_breaks_the_protocol() {
    for payload in [
        json!({"content": "more"}),
        json!({"refusal": ""}),
        json!({"reasoning": "more"}),
        json!({"tool_calls": [{"index": 1, "id": "b", "function": {"name": "read", "arguments": "{}"}}]}),
    ] {
        let repeated =
            chunk(&json!({"choices": [{"index": 0, "delta": payload, "finish_reason": "stop"}]}));
        assert_eq!(
            decode_with(
                ReasoningField::Reasoning,
                vec![finish("stop"), repeated, Frame::Done]
            ),
            Err(InvalidReason::Protocol),
            "{payload}"
        );
    }
}

#[test]
fn the_same_finish_reason_again_changes_nothing() {
    // As OpenRouter ends a stream: the finish reason, then the usage chunk
    // carrying it again with an empty delta.
    let repeated = chunk(&json!({
        "id": "resp-1",
        "choices": [{"index": 0, "delta": {"content": "", "role": "assistant"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 20, "completion_tokens": 6},
    }));
    let once = decode(vec![
        delta(&json!({"content": "sign of life"})),
        finish("stop"),
        usage(&json!({"prompt_tokens": 20, "completion_tokens": 6})),
        Frame::Done,
    ])
    .unwrap();
    let twice = decode(vec![
        delta(&json!({"content": "sign of life"})),
        finish("stop"),
        repeated,
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(twice, once);
    let stops = twice
        .iter()
        .filter(|event| matches!(event, StreamEvent::Stop(_)))
        .count();
    assert_eq!(stops, 1);
    let calls = decode(vec![
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{}"}}])),
        finish("tool_calls"),
        finish("tool_calls"),
        Frame::Done,
    ])
    .unwrap();
    let ends = calls
        .iter()
        .filter(|event| matches!(event, StreamEvent::ToolCallEnd { .. }))
        .count();
    assert_eq!(ends, 1);
}

#[test]
fn a_response_without_a_finish_reason_closes_its_calls_before_it_stops() {
    let events = decode(vec![
        calls(&json!([{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{}"}}])),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(events[3], StreamEvent::ToolCallEnd { index: 0 });
    assert_eq!(
        events[4],
        StreamEvent::Stop(StopReason::Other("unspecified".to_owned()))
    );
}

#[test]
fn malformed_chunks_error_chunks_and_an_end_before_done_break_the_stream() {
    assert_eq!(
        decode(vec![Frame::Data("{not json".to_owned())]),
        Err(InvalidReason::Protocol)
    );
    let error = chunk(&json!({"error": {"message": "overloaded"}}));
    assert_eq!(decode(vec![error]), Err(InvalidReason::Protocol));
    assert_eq!(
        decode(vec![finish("stop")]),
        Err(InvalidReason::EofBeforeDone)
    );
}

#[test]
fn usage_keeps_each_count_reported() {
    let last_usage = |usage_json: Value| {
        let events = decode(vec![finish("stop"), usage(&usage_json), Frame::Done]).unwrap();
        match &events[events.len() - 2] {
            StreamEvent::Usage {
                usage,
                is_final: true,
            } => *usage,
            other => panic!("not the final usage: {other:?}"),
        }
    };
    let cached = json!({"prompt_tokens": 100, "completion_tokens": 5, "total_tokens": 105,
        "prompt_tokens_details": {"cached_tokens": 60}});
    assert_eq!(last_usage(cached), reported(40, 5, 60));
    let partial = last_usage(json!({"prompt_tokens": 10}));
    assert_eq!((partial.input, partial.output), (Some(10), None));
    let too_cached = json!({"prompt_tokens": 10, "completion_tokens": 5,
        "prompt_tokens_details": {"cached_tokens": 11}});
    assert_eq!(last_usage(too_cached), reported(0, 5, 11));
    // No usage at all: the final event carries no counts.
    let events = decode(vec![finish("stop"), Frame::Done]).unwrap();
    assert_eq!(
        events[2],
        StreamEvent::Usage {
            usage: PendingUsage::default(),
            is_final: true
        }
    );
}

#[test]
fn a_failure_carries_the_usage_seen_so_far() {
    let mut decoder = Decoder::new(ReasoningField::None);
    decoder
        .frame(usage(&json!({"prompt_tokens": 7, "completion_tokens": 2})))
        .unwrap();
    let seen = decoder.usage_seen();
    assert_eq!(seen, UsageSeen(Some(reported(7, 2, 0))));
}

#[test]
fn a_stream_cut_after_a_prompt_count_keeps_it_and_its_cost() {
    let frames = vec![
        delta(&json!({"content": "Half"})),
        usage(&json!({"prompt_tokens": 1000})),
    ];
    let Outcome::Failed { error, .. } = assembled(frames) else {
        panic!("the stream ended before `[DONE]`");
    };
    let usage = error.usage().usage();
    assert_eq!((usage.input, usage.output), (1000, 0));
    let prices = Prices {
        input: "3".parse().unwrap(),
        output: "15".parse().unwrap(),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    };
    assert_eq!(prices.cost(&usage), Some("0.003".parse().unwrap()));
}

#[test]
fn reasoning_is_read_from_the_dialects_field_only() {
    let frames = || {
        vec![
            delta(&json!({"reasoning": "via reasoning", "reasoning_content": "via content"})),
            finish("stop"),
            Frame::Done,
        ]
    };
    let reasoning = |events: Vec<StreamEvent>| {
        events
            .into_iter()
            .filter_map(|event| match event {
                StreamEvent::ReasoningDelta(text) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        reasoning(decode_with(ReasoningField::Reasoning, frames()).unwrap()),
        ["via reasoning"]
    );
    assert_eq!(
        reasoning(decode_with(ReasoningField::ReasoningContent, frames()).unwrap()),
        ["via content"]
    );
    assert_eq!(reasoning(decode(frames()).unwrap()), Vec::<String>::new());
}

#[test]
fn choices_past_the_first_are_ignored() {
    let both = chunk(&json!({"choices": [
        {"index": 1, "delta": {"content": "other"}},
        {"index": 0, "delta": {"content": "mine"}}
    ]}));
    let events = decode(vec![both, finish("stop"), Frame::Done]).unwrap();
    assert_eq!(events[1], text("mine"));
    assert_eq!(events[2], StreamEvent::Stop(StopReason::End));
}

#[test]
fn a_whole_stream_through_the_framer_and_the_assembler_settles() {
    let stream = concat!(
        ": keepalive\n\n",
        "data: {\"id\":\"r\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"héllo \"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"wörld\"},\"finish_reason\":\"stop\"}],",
        "\"unknown\":true}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\n\n",
        "data: [DONE]\n\n",
    );
    // Split inside a frame and inside a character.
    let bytes = stream.as_bytes();
    let split = stream.find('ö').unwrap() + 1;
    let mut framer = Framer::new();
    let mut read = Vec::new();
    framer.push(&bytes[..split], &mut read).unwrap();
    framer.push(&bytes[split..], &mut read).unwrap();
    let Outcome::Done { completion, .. } = assembled(read) else {
        panic!("the stream failed");
    };
    assert_eq!(
        completion.content,
        [ContentBlock::Text {
            text: "héllo wörld".to_owned()
        }]
    );
    assert_eq!(
        (completion.usage().input, completion.usage().output),
        (4, 2)
    );
}

#[test]
fn each_usage_count_is_replaced_only_by_a_later_report_of_it() {
    let events = decode(vec![
        finish("stop"),
        usage(&json!({"prompt_tokens": 100, "prompt_tokens_details": {"cached_tokens": 30}})),
        usage(&json!({"completion_tokens": 5})),
        usage(&json!({"completion_tokens": 7, "total_tokens": 107})),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events[events.len() - 2],
        StreamEvent::Usage {
            usage: reported(70, 7, 30),
            is_final: true
        }
    );
}

#[test]
fn an_empty_refusal_after_the_finish_breaks_the_protocol() {
    assert_eq!(
        decode(vec![
            finish("stop"),
            delta(&json!({"refusal": ""})),
            Frame::Done
        ]),
        Err(InvalidReason::Protocol)
    );
}

#[test]
fn tokens_written_to_a_cache_are_counted_apart_from_fresh_input() {
    let events = decode(vec![
        finish("stop"),
        usage(&json!({
            "prompt_tokens": 2684,
            "completion_tokens": 4,
            "prompt_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 2680},
        })),
        usage(&json!({"prompt_tokens_details": {"cached_tokens": 0}})),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events[events.len() - 2],
        StreamEvent::Usage {
            usage: PendingUsage {
                input: Some(4),
                output: Some(4),
                cache_read: Some(0),
                cache_write: Some(2680),
            },
            is_final: true
        }
    );
}

#[test]
fn reasoning_content_and_each_calls_extra_content_come_back_as_the_state_of_the_reply() {
    let signature = json!({"google": {"thought_signature": "c2ln"}});
    let frames = || {
        vec![
            delta(&json!({"reasoning_content": "Look "})),
            delta(&json!({"reasoning_content": "first."})),
            calls(
                &json!([{"index": 0, "id": "c1", "function": {"name": "read", "arguments": "{}"}, "extra_content": signature}]),
            ),
            calls(
                &json!([{"index": 1, "id": "c2", "function": {"name": "read", "arguments": "{}"}}]),
            ),
            finish("tool_calls"),
            Frame::Done,
        ]
    };
    let state = |events: &[StreamEvent]| {
        events
            .iter()
            .position(|event| matches!(event, StreamEvent::Opaque(_)))
            .map(|at| (at, events[at].clone()))
    };
    let events = decode_with(ReasoningField::ReasoningContent, frames()).unwrap();
    let (at, opaque) = state(&events).unwrap();
    assert_eq!(
        opaque,
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::OpenAiCompatible,
            payload: json!({"reasoning_content": "Look first.", "extra_content": {"c1": signature}}),
            endpoint: None,
        })
    );
    assert_eq!(events[at - 1], StreamEvent::ToolCallEnd { index: 1 });
    assert_eq!(events[at + 1], StreamEvent::Stop(StopReason::ToolUse));
    // Reasoning read from `reasoning` is not wanted back.
    let events = decode_with(ReasoningField::Reasoning, frames()).unwrap();
    assert_eq!(
        state(&events).unwrap().1,
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::OpenAiCompatible,
            payload: json!({"extra_content": {"c1": signature}}),
            endpoint: None,
        })
    );
    let plain = decode(vec![
        delta(&json!({"content": "Hi."})),
        finish("stop"),
        Frame::Done,
    ]);
    assert_eq!(state(&plain.unwrap()), None);
}

/// Google's address sends each call whole, in a chunk of its own, with an
/// id but no index, and the thought signature on the first only.
fn whole_calls() -> Vec<Frame> {
    vec![
        chunk(
            &json!({"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [
            {"extra_content": {"google": {"thought_signature": "c2ln"}},
             "function": {"arguments": "{\"path\":\"notes.txt\"}", "name": "read"},
             "id": "call_1", "type": "function"}]}}]}),
        ),
        chunk(
            &json!({"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [
            {"function": {"arguments": "{\"path\":\"one.txt\"}", "name": "read"},
             "id": "call_2", "type": "function"}]}}]}),
        ),
        chunk(
            &json!({"choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": "stop"}]}),
        ),
        Frame::Done,
    ]
}

#[test]
fn calls_without_an_index_each_start_by_their_id_and_keep_the_first_ones_signature() {
    let Outcome::Done { completion, .. } = assembled(whole_calls()) else {
        panic!("the stream failed");
    };
    let calls: Vec<(&str, &Disposition)> = completion
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse {
                id, disposition, ..
            } => Some((id.as_str(), disposition)),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("call_1", &Disposition::Executable),
            ("call_2", &Disposition::Executable)
        ]
    );
    assert!(completion.content.contains(&ContentBlock::Opaque {
        protocol: Protocol::OpenAiCompatible,
        payload: json!({"extra_content": {"call_1": {"google": {"thought_signature": "c2ln"}}}}),
        endpoint: None,
    }));
}

#[test]
fn a_call_without_an_index_continues_over_chunks_without_an_id_or_with_its_own() {
    let events = decode(vec![
        calls(&json!([{"id": "c1", "function": {"name": "read", "arguments": "{\"pa"}}])),
        calls(&json!([{"function": {"arguments": "th\":"}}])),
        calls(&json!([{"id": "c1", "function": {"arguments": "1}"}}])),
        finish("tool_calls"),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events[1..5],
        [
            start(0, "c1", "read"),
            args(0, "{\"pa"),
            args(0, "th\":"),
            args(0, "1}")
        ]
    );
    assert!(events.contains(&StreamEvent::ToolCallEnd { index: 0 }));
    assert!(!events.contains(&StreamEvent::ToolCallEnd { index: 1 }));
}

#[test]
fn thinking_left_out_of_the_completion_count_is_counted_as_output() {
    let events = decode(vec![
        delta(&json!({"content": "Hi."})),
        finish("stop"),
        usage(&json!({"completion_tokens": 37, "prompt_tokens": 3082, "total_tokens": 3166})),
        Frame::Done,
    ])
    .unwrap();
    assert_eq!(
        events.last_chunk::<2>().unwrap()[0],
        StreamEvent::Usage {
            usage: reported(3082, 84, 0),
            is_final: true,
        }
    );
}
