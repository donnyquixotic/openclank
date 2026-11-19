use oclank_core::provider::{InvalidReason, PendingUsage};
use serde_json::{Value, json};

use super::*;

fn decode(events: &[Value]) -> (Vec<StreamEvent>, Result<(), InvalidReason>) {
    let mut decoder = Decoder::default();
    let mut out = Vec::new();
    for event in events {
        match decoder.frame(Frame::Data(event.to_string())) {
            Ok(events) => out.extend(events),
            Err(reason) => return (out, Err(reason)),
        }
    }
    let ended = decoder.end();
    (out, ended)
}

fn start() -> Value {
    json!({"type": "message_start", "message": {"id": "msg_1", "usage": {
        "input_tokens": 10, "output_tokens": 1,
        "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20
    }}})
}

fn stop(reason: &str) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 42}}),
        json!({"type": "message_stop"}),
    ]
}

fn block_start(index: u32, block: &Value) -> Value {
    json!({"type": "content_block_start", "index": index, "content_block": block})
}

fn delta(index: u32, delta: &Value) -> Value {
    json!({"type": "content_block_delta", "index": index, "delta": delta})
}

fn block_stop(index: u32) -> Value {
    json!({"type": "content_block_stop", "index": index})
}

fn usage(output: u64) -> PendingUsage {
    PendingUsage {
        input: Some(10),
        output: Some(output),
        cache_read: Some(100),
        cache_write: Some(20),
    }
}

#[test]
fn a_reply_with_thinking_text_and_a_call_decodes_in_wire_order() {
    let mut events = vec![
        start(),
        json!({"type": "ping"}),
        block_start(
            0,
            &json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        delta(
            0,
            &json!({"type": "thinking_delta", "thinking": "Look first."}),
        ),
        delta(0, &json!({"type": "signature_delta", "signature": "c2ln"})),
        block_stop(0),
        block_start(1, &json!({"type": "text", "text": ""})),
        delta(1, &json!({"type": "text_delta", "text": "Reading."})),
        block_stop(1),
        block_start(
            2,
            &json!({"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}}),
        ),
        delta(
            2,
            &json!({"type": "input_json_delta", "partial_json": "{\"path\":"}),
        ),
        delta(
            2,
            &json!({"type": "input_json_delta", "partial_json": "\"a.rs\"}"}),
        ),
        block_stop(2),
    ];
    events.extend(stop("tool_use"));
    let (out, ended) = decode(&events);
    assert_eq!(ended, Ok(()));
    assert_eq!(
        out,
        vec![
            StreamEvent::Started {
                response_id: Some("msg_1".to_owned())
            },
            StreamEvent::Usage {
                usage: usage(1),
                is_final: false
            },
            StreamEvent::ReasoningDelta("Look first.".to_owned()),
            StreamEvent::Opaque(ContentBlock::Opaque {
                protocol: Protocol::AnthropicMessages,
                payload: json!({"type": "thinking", "thinking": "Look first.", "signature": "c2ln"}),
            }),
            StreamEvent::TextDelta("Reading.".to_owned()),
            StreamEvent::ToolCallStart {
                index: 2,
                id: "toolu_1".to_owned(),
                name: "read".to_owned()
            },
            StreamEvent::ToolCallArgsDelta {
                index: 2,
                text: "{\"path\":".to_owned()
            },
            StreamEvent::ToolCallArgsDelta {
                index: 2,
                text: "\"a.rs\"}".to_owned()
            },
            StreamEvent::ToolCallEnd { index: 2 },
            StreamEvent::Usage {
                usage: usage(42),
                is_final: false
            },
            StreamEvent::Stop(StopReason::ToolUse),
            StreamEvent::Usage {
                usage: usage(42),
                is_final: true
            },
            StreamEvent::Done,
        ]
    );
}

#[test]
fn redacted_thinking_goes_back_whole_and_unknown_blocks_are_passed_over() {
    let mut events = vec![
        start(),
        block_start(0, &json!({"type": "redacted_thinking", "data": "b3BhcXVl"})),
        block_stop(0),
        block_start(1, &json!({"type": "server_tool_use", "id": "x"})),
        delta(1, &json!({"type": "citations_delta"})),
        block_stop(1),
        json!({"type": "a_later_event"}),
    ];
    events.extend(stop("end_turn"));
    let (out, ended) = decode(&events);
    assert_eq!(ended, Ok(()));
    assert!(out.contains(&StreamEvent::Opaque(ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!({"type": "redacted_thinking", "data": "b3BhcXVl"}),
    })));
    assert!(out.contains(&StreamEvent::Stop(StopReason::End)));
    assert_eq!(
        out.iter()
            .filter(|event| matches!(event, StreamEvent::Opaque(_)))
            .count(),
        1
    );
}

#[test]
fn each_stop_reason_maps_to_the_engines() {
    for (reason, expected) in [
        ("end_turn", StopReason::End),
        ("stop_sequence", StopReason::End),
        ("tool_use", StopReason::ToolUse),
        ("max_tokens", StopReason::MaxTokens),
        ("refusal", StopReason::Refusal),
        ("pause_turn", StopReason::Other("pause_turn".to_owned())),
    ] {
        let mut events = vec![start()];
        events.extend(stop(reason));
        let (out, _) = decode(&events);
        assert!(out.contains(&StreamEvent::Stop(expected)), "{reason}");
    }
    let (out, ended) = decode(&[start(), json!({"type": "message_stop"})]);
    assert_eq!(ended, Ok(()));
    assert!(out.contains(&StreamEvent::Stop(StopReason::Other(
        "unspecified".to_owned()
    ))));
}

#[test]
fn a_stream_that_breaks_the_wires_order_fails_as_a_protocol_error() {
    let text = || block_start(0, &json!({"type": "text", "text": ""}));
    for (case, events) in [
        ("before the start", vec![text()]),
        ("a second start", vec![start(), start()]),
        (
            "an error event",
            vec![
                start(),
                json!({"type": "error", "error": {"type": "overloaded_error"}}),
            ],
        ),
        ("not JSON", vec![start(), json!("not an event")]),
        (
            "a delta to no block",
            vec![
                start(),
                delta(3, &json!({"type": "text_delta", "text": "x"})),
            ],
        ),
        (
            "a delta of another kind",
            vec![
                start(),
                text(),
                delta(
                    0,
                    &json!({"type": "input_json_delta", "partial_json": "{}"}),
                ),
            ],
        ),
        ("a block started twice", vec![start(), text(), text()]),
        ("a stop of no block", vec![start(), block_stop(0)]),
        (
            "a block open at the end",
            vec![start(), text(), json!({"type": "message_stop"})],
        ),
        (
            "content after the stop reason",
            vec![
                start(),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
                text(),
            ],
        ),
        (
            "a second stop reason",
            vec![
                start(),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
            ],
        ),
    ] {
        assert_eq!(decode(&events).1, Err(InvalidReason::Protocol), "{case}");
    }
}

#[test]
fn a_stream_that_ends_before_message_stop_says_so_with_its_usage() {
    let mut decoder = Decoder::default();
    decoder.frame(Frame::Data(start().to_string())).unwrap();
    assert_eq!(decoder.end(), Err(InvalidReason::EofBeforeDone));
    assert_eq!(decoder.usage_seen(), UsageSeen(Some(usage(1))));
    assert!(!decoder.is_done());
    assert_eq!(decoder.frame(Frame::Done), Err(InvalidReason::Protocol));
}

#[test]
fn thinking_past_its_bound_is_oversized() {
    let long = "x".repeat(MAX_OPAQUE_BYTES / 2 + 1);
    let events = [
        start(),
        block_start(0, &json!({"type": "thinking", "thinking": long})),
        delta(0, &json!({"type": "thinking_delta", "thinking": long})),
    ];
    assert_eq!(decode(&events).1, Err(InvalidReason::Oversized));
    let events = [
        start(),
        block_start(0, &json!({"type": "thinking", "thinking": long})),
        delta(0, &json!({"type": "signature_delta", "signature": long})),
    ];
    assert_eq!(decode(&events).1, Err(InvalidReason::Oversized));
}
