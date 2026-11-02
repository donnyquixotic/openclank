//! The semantic bounds and the screening of provider-controlled identities.

use super::*;

#[test]
fn the_thirty_third_call_fails_the_stream_counting_duplicates() {
    let redactor = Redactor::new();
    let mut events = vec![started()];
    for n in 0..32 {
        events.extend([call(0, &format!("c{n}")), end(0)]);
    }
    events.push(call(0, "one too many"));
    let (partial, error) = failed(run(&redactor, events).1);
    assert_eq!(invalid(&error), InvalidReason::Oversized);
    assert_eq!(calls(&partial.unwrap()).len(), MAX_CALLS);
}

#[test]
fn every_semantic_bound_holds_at_its_edge_and_fails_one_byte_past_it() {
    let redactor = Redactor::new();
    let at = |events: Vec<StreamEvent>| {
        let mut events = events;
        events.extend(tail(StopReason::End));
        run(&redactor, events).1
    };
    let words = "a".repeat(MAX_TEXT_BYTES);
    assert!(matches!(
        at(vec![started(), text(&words)]),
        Outcome::Done { .. }
    ));
    let (partial, error) = failed(at(vec![started(), text(&words), text("a")]));
    assert_eq!(invalid(&error), InvalidReason::Oversized);
    assert!(partial.is_some(), "the accepted prefix is kept");

    let filler = format!("{{\"k\":\"{}\"}}", "b".repeat(MAX_ARGS_BYTES - 8));
    assert_eq!(filler.len(), MAX_ARGS_BYTES);
    let edge = done(at(vec![started(), call(0, "a"), args(0, &filler), end(0)]));
    assert_eq!(calls(&edge)[0].1, Disposition::Executable);
    let past = vec![started(), call(0, "a"), args(0, &filler), args(0, " ")];
    let (_, error) = failed(at(past));
    assert_eq!(invalid(&error), InvalidReason::Oversized);

    let opaque = |len: usize| {
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: json!("o".repeat(len)),
        })
    };
    let overhead = serde_json::to_string(&ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!(""),
    })
    .unwrap()
    .len();
    let fits = at(vec![started(), opaque(MAX_OPAQUE_BYTES - overhead)]);
    assert_eq!(done(fits).content.len(), 1);
    let past = at(vec![started(), opaque(MAX_OPAQUE_BYTES - overhead + 1)]);
    assert_eq!(invalid(&failed(past).1), InvalidReason::Oversized);
}

#[test]
fn identities_with_a_credential_or_past_their_bound_are_replaced() {
    let redactor = Redactor::new();
    let mut events = vec![
        StreamEvent::Started {
            response_id: Some(KEY.to_owned()),
        },
        StreamEvent::ToolCallStart {
            index: 0,
            id: KEY.to_owned(),
            name: "shell".to_owned(),
        },
        end(0),
        StreamEvent::ToolCallStart {
            index: 1,
            id: "i".repeat(257),
            name: "shell".to_owned(),
        },
        end(1),
    ];
    events.extend(tail(StopReason::Other(format!("odd {KEY}"))));
    let completion = done(run(&redactor, events).1);
    assert_eq!(completion.response_id, None);
    let found: Vec<(String, Disposition)> =
        calls(&completion).into_iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(
        found,
        [
            (
                "rejected-0".to_owned(),
                Disposition::NotExecutable(RejectReason::Credential)
            ),
            (
                "rejected-1".to_owned(),
                Disposition::NotExecutable(RejectReason::Unparsed)
            ),
        ]
    );
    let Some(StopReason::Other(named)) = &completion.stop else {
        panic!("a named stop");
    };
    assert!(!named.contains("abc") && named.len() <= 256, "{named}");
}
