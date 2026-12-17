use openclank_core::provider::{InvalidReason, PendingUsage};
use serde_json::{Value, json};

use super::*;

fn decode(events: &[Value]) -> (Vec<StreamEvent>, Result<(), Broken>) {
    let mut decoder = Decoder::default();
    let mut out = Vec::new();
    for event in events {
        match decoder.frame(Frame::Data(event.to_string())) {
            Ok(events) => out.extend(events),
            Err(broken) => return (out, Err(broken)),
        }
    }
    let ended = decoder.end().map_err(Broken::from);
    (out, ended)
}

fn created() -> Value {
    json!({"type": "response.created", "response": {"id": "resp_1", "status": "in_progress"}})
}

fn completed(usage: &Value) -> Value {
    json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed", "usage": usage}})
}

fn usage() -> Value {
    json!({"input_tokens": 1000, "output_tokens": 50,
           "input_tokens_details": {"cached_tokens": 600, "cache_write_tokens": 100},
           "output_tokens_details": {"reasoning_tokens": 30}})
}

fn added(index: u32, item: &Value) -> Value {
    json!({"type": "response.output_item.added", "output_index": index, "item": item})
}

fn done(index: u32, item: &Value) -> Value {
    json!({"type": "response.output_item.done", "output_index": index, "item": item})
}

fn delta(kind: &str, index: u32, text: &str) -> Value {
    json!({"type": kind, "output_index": index, "item_id": "x", "content_index": 0, "delta": text})
}

fn state(payload: Value) -> StreamEvent {
    StreamEvent::Opaque(ContentBlock::Opaque {
        protocol: Protocol::OpenAiResponses,
        payload,
        endpoint: None,
    })
}

#[test]
fn reasoning_text_and_calls_stream_in_order_with_the_state_to_send_back() {
    let reasoning = json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "gAAA",
                           "summary": [{"type": "summary_text", "text": "Look."}]});
    let call = |id: &str, arguments: &str| json!({"type": "function_call", "id": "fc", "call_id": id, "name": "read", "arguments": arguments});
    let (events, ended) = decode(&[
        created(),
        added(
            0,
            &json!({"type": "reasoning", "id": "rs_1", "summary": []}),
        ),
        json!({"type": "response.reasoning_summary_part.added", "output_index": 0, "summary_index": 0, "part": {"type": "summary_text", "text": ""}}),
        json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "summary_index": 0, "delta": "Look."}),
        json!({"type": "response.reasoning_summary_part.added", "output_index": 0, "summary_index": 1, "part": {"type": "summary_text", "text": ""}}),
        json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "summary_index": 1, "delta": "Then read."}),
        done(0, &reasoning),
        added(
            1,
            &json!({"type": "message", "role": "assistant", "phase": "commentary", "content": []}),
        ),
        delta("response.output_text.delta", 1, "Reading."),
        done(1, &json!({"type": "message", "phase": "commentary"})),
        added(2, &call("c1", "")),
        delta("response.function_call_arguments.delta", 2, "{\"path\":"),
        delta("response.function_call_arguments.delta", 2, "\"a.rs\"}"),
        done(2, &call("c1", "{\"path\":\"a.rs\"}")),
        added(3, &call("c2", "")),
        delta("response.function_call_arguments.delta", 3, "{}"),
        done(3, &call("c2", "{}")),
        completed(&usage()),
    ]);
    assert_eq!(ended, Ok(()));
    let tail = vec![
        StreamEvent::Stop(StopReason::ToolUse),
        StreamEvent::Usage {
            usage: PendingUsage {
                input: Some(300),
                output: Some(50),
                cache_read: Some(600),
                cache_write: Some(100),
            },
            is_final: true,
        },
        StreamEvent::Done,
    ];
    let mut expected = vec![
        StreamEvent::Started {
            response_id: Some("resp_1".to_owned()),
        },
        StreamEvent::ReasoningDelta("Look.".to_owned()),
        StreamEvent::ReasoningDelta("\n\n".to_owned()),
        StreamEvent::ReasoningDelta("Then read.".to_owned()),
        state(reasoning),
        state(json!({"type": "message_phase", "phase": "commentary"})),
        StreamEvent::TextDelta("Reading.".to_owned()),
        StreamEvent::ToolCallStart {
            index: 2,
            id: "c1".to_owned(),
            name: "read".to_owned(),
        },
        StreamEvent::ToolCallArgsDelta {
            index: 2,
            text: "{\"path\":".to_owned(),
        },
        StreamEvent::ToolCallArgsDelta {
            index: 2,
            text: "\"a.rs\"}".to_owned(),
        },
        StreamEvent::ToolCallEnd { index: 2 },
        StreamEvent::ToolCallStart {
            index: 3,
            id: "c2".to_owned(),
            name: "read".to_owned(),
        },
        StreamEvent::ToolCallArgsDelta {
            index: 3,
            text: "{}".to_owned(),
        },
        StreamEvent::ToolCallEnd { index: 3 },
    ];
    expected.extend(tail);
    assert_eq!(events, expected);
}

#[test]
fn a_reply_stops_as_its_end_says() {
    let stop = |events: &[Value]| {
        let (events, ended) = decode(events);
        assert_eq!(ended, Ok(()));
        events.into_iter().find_map(|event| match event {
            StreamEvent::Stop(stop) => Some(stop),
            _ => None,
        })
    };
    let text = delta("response.output_text.delta", 0, "Hi.");
    assert_eq!(
        stop(&[created(), text.clone(), completed(&usage())]),
        Some(StopReason::End)
    );
    let refused = delta("response.refusal.delta", 0, "I can't.");
    assert_eq!(
        stop(&[created(), refused, completed(&usage())]),
        Some(StopReason::Refusal)
    );
    let incomplete = |reason: &str| {
        json!({"type": "response.incomplete", "response": {"status": "incomplete",
               "incomplete_details": {"reason": reason}, "usage": usage()}})
    };
    assert_eq!(
        stop(&[created(), text, incomplete("max_output_tokens")]),
        Some(StopReason::MaxTokens)
    );
    assert_eq!(
        stop(&[created(), incomplete("content_filter")]),
        Some(StopReason::ContentFilter)
    );
    let call = json!({"type": "function_call", "call_id": "c1", "name": "read"});
    let (events, ended) = decode(&[
        created(),
        added(0, &call),
        delta("response.function_call_arguments.delta", 0, "{\"pa"),
        incomplete("max_output_tokens"),
    ]);
    assert_eq!(ended, Ok(()), "a call cut off at the limit ends with it");
    assert_eq!(
        events[3..5],
        [
            StreamEvent::ToolCallEnd { index: 0 },
            StreamEvent::Stop(StopReason::MaxTokens)
        ]
    );
}

#[test]
fn a_failure_inside_the_reply_ends_it_as_the_status_that_says_the_same() {
    let failed = |code: Option<&str>| {
        json!({"type": "response.failed", "response": {"status": "failed",
               "error": {"code": code, "message": "Try again later."}}})
    };
    for (code, status) in [
        (Some("rate_limit_exceeded"), 429),
        (Some("server_is_overloaded"), 503),
        (Some("server_error"), 500),
        (None, 500),
        (Some("insufficient_quota"), 400),
        (Some("invalid_prompt"), 400),
    ] {
        let (events, ended) = decode(&[
            created(),
            delta("response.output_text.delta", 0, "Partly."),
            failed(code),
        ]);
        assert_eq!(events.len(), 2, "{code:?}: what came before stays");
        assert_eq!(
            ended,
            Err(Broken::Reported {
                code: status,
                message: "Try again later.".to_owned()
            }),
            "{code:?}"
        );
    }
    let error =
        json!({"type": "error", "code": "server_is_overloaded", "message": "Busy.", "param": null});
    assert_eq!(
        decode(&[created(), error]).1,
        Err(Broken::Reported {
            code: 503,
            message: "Busy.".to_owned()
        })
    );
}

#[test]
fn a_stream_that_breaks_the_protocol_is_invalid() {
    let invalid = |events: &[Value]| decode(events).1.map_err(Broken::invalid);
    assert_eq!(
        invalid(&[
            created(),
            delta("response.function_call_arguments.delta", 5, "{}")
        ]),
        Err(InvalidReason::Protocol),
        "arguments for a call that never started"
    );
    let call = json!({"type": "function_call", "call_id": "c1", "name": "read"});
    assert_eq!(
        invalid(&[created(), added(0, &call), completed(&usage())]),
        Err(InvalidReason::Protocol),
        "a call still open at the end"
    );
    assert_eq!(
        invalid(&[created(), delta("response.output_text.delta", 0, "Hi.")]),
        Err(InvalidReason::EofBeforeDone)
    );
    let mut decoder = Decoder::default();
    assert_eq!(
        decoder.frame(Frame::Done).map_err(Broken::invalid),
        Err(InvalidReason::EofBeforeDone)
    );
    assert_eq!(
        Decoder::default()
            .frame(Frame::Data("not json".to_owned()))
            .map_err(Broken::invalid),
        Err(InvalidReason::Protocol)
    );
}

#[test]
fn events_this_adapter_never_asks_for_are_passed_over() {
    let (events, ended) = decode(&[
        created(),
        json!({"type": "response.in_progress", "response": {}}),
        json!({"type": "keepalive"}),
        json!({"type": "response.content_part.added", "output_index": 0, "content_index": 0, "part": {}}),
        delta("response.output_text.delta", 0, "Hi."),
        completed(&usage()),
    ]);
    assert_eq!(ended, Ok(()));
    assert_eq!(events[1], StreamEvent::TextDelta("Hi.".to_owned()));
}
