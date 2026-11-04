//! Offering bounds and verbatim historical representation.

use super::*;
use crate::record::{
    ContentHash, ContextSummary, MAX_LINE_BYTES, Record, RecordBody, Seq, TurnStarted,
};
use serde_json::{Value, json};

fn full_names() -> Vec<String> {
    (0..253)
        .map(|n| format!("{n:04}{}", "x".repeat(252)))
        .chain(["zzzzz".to_owned()])
        .collect()
}

fn started() -> TurnStarted {
    TurnStarted {
        turn: u32::MAX,
        inputs: Vec::new(),
        tools: None,
        policy: Seq(u64::MAX),
        bindings: Seq(u64::MAX),
        depth: 1,
        context: ContextSummary {
            prefix_hash: ContentHash::of(b"prefix"),
            estimated_tokens: u64::MAX,
        },
    }
}

#[test]
fn complete_array_bound_includes_every_quote_comma_and_bracket() {
    let names = full_names();
    assert_eq!(
        serde_json::to_vec(&names).unwrap().len(),
        MAX_OFFERED_TOOLS_BYTES
    );
    let tools = OfferedTools::new(names.clone()).unwrap();
    assert_eq!(tools.as_slice(), names);
    assert_eq!(
        serde_json::from_value::<OfferedTools>(json!(names)).unwrap(),
        tools
    );
    let mut too_large = names;
    too_large.last_mut().unwrap().push('z');
    assert_eq!(
        OfferedTools::new(too_large),
        Err(OfferedToolsError::TooLarge)
    );
}

#[test]
fn names_use_exact_encoded_utf8_bounds_and_strict_byte_order() {
    for name in [
        "é".repeat(128),
        "\"".repeat(128),
        "\n".repeat(128),
        format!("{}xxxx", "\0".repeat(42)),
    ] {
        assert_eq!(encoded_len(&name), MAX_OFFERED_TOOL_NAME_BYTES);
        assert!(OfferedTools::new(vec![name.clone()]).is_ok());
        assert_eq!(
            OfferedTools::new(vec![format!("{name}x")]),
            Err(OfferedToolsError::NameTooLong)
        );
    }
    for (names, error) in [
        (vec![String::new()], OfferedToolsError::EmptyName),
        (vec!["user_shell".to_owned()], OfferedToolsError::UserShell),
        (
            vec!["read".to_owned(), "Read".to_owned()],
            OfferedToolsError::Order,
        ),
        (
            vec!["read".to_owned(), "read".to_owned()],
            OfferedToolsError::Order,
        ),
    ] {
        assert_eq!(OfferedTools::new(names), Err(error));
    }
    let exact = vec![
        "Read".to_owned(),
        "future_unknown".to_owned(),
        "réad".to_owned(),
    ];
    assert_eq!(OfferedTools::new(exact.clone()).unwrap().as_slice(), exact);
}

#[test]
fn historical_absence_differs_from_empty_and_present_null_is_invalid() {
    let old = serde_json::to_value(started()).unwrap();
    assert!(old.get("tools").is_none());
    assert_eq!(
        serde_json::from_value::<TurnStarted>(old.clone())
            .unwrap()
            .tools,
        None
    );
    let mut empty = old.clone();
    empty["tools"] = json!([]);
    let read: TurnStarted = serde_json::from_value(empty.clone()).unwrap();
    assert_eq!(read.tools, Some(OfferedTools::default()));
    assert_eq!(serde_json::to_value(read).unwrap(), empty);
    for invalid in [
        Value::Null,
        json!(false),
        json!("read"),
        json!({}),
        json!([3]),
        json!(["read", "read"]),
        json!(["user_shell"]),
    ] {
        let mut changed = old.clone();
        changed["tools"] = invalid;
        assert!(serde_json::from_value::<TurnStarted>(changed).is_err());
    }
}

#[test]
fn simultaneous_maximum_input_and_offering_arrays_fit_one_record() {
    let mut turn = started();
    turn.tools = Some(OfferedTools::new(full_names()).unwrap());
    turn.inputs = std::iter::once(Seq(10_000_000_000_000))
        .chain((0..3120).map(|n| Seq(10_000_000_000_000_000_000 + n)))
        .collect();
    assert_eq!(
        serde_json::to_vec(&turn.inputs).unwrap().len(),
        MAX_OFFERED_TOOLS_BYTES
    );
    let line = serde_json::to_vec(&Record {
        seq: Seq(u64::MAX),
        at: "2026-11-04T00:00:00.000Z".to_owned(),
        body: RecordBody::TurnStarted(turn),
        redacted: false,
    })
    .unwrap();
    assert!(line.len() + 1 < MAX_LINE_BYTES);
}
