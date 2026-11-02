use std::fmt::Write as _;

use serde_json::json;

use super::*;

mod samples;

use samples::{from_json, header, money, request_bodies, sample_records, tool_bodies};

fn parse(line: &str) -> Result<Record, serde_json::Error> {
    serde_json::from_str(line)
}

#[test]
fn the_written_format_is_pinned() {
    let mut lines = String::new();
    for record in sample_records() {
        let line = serde_json::to_string(&record).unwrap();
        writeln!(lines, "{line}").unwrap();
    }
    insta::assert_snapshot!(lines);
}

#[test]
fn every_record_reads_back_as_written() {
    for record in sample_records() {
        let line = serde_json::to_string(&record).unwrap();
        assert_eq!(parse(&line).unwrap(), record, "{line}");
    }
}

#[test]
fn common_fields_lead_every_line_in_order() {
    for record in sample_records() {
        let line = serde_json::to_string(&record).unwrap();
        let seq = format!("{{\"seq\":{},\"at\":\"", record.seq.0);
        assert!(line.starts_with(&seq), "{line}");
        let type_at = line.find("\",\"type\":\"").expect("a type field");
        assert_eq!(type_at, seq.len() + record.at.len(), "{line}");
    }
}

#[test]
fn the_redacted_flag_appears_only_when_set() {
    let mut record = header(1, 1);
    assert!(!serde_json::to_string(&record).unwrap().contains("redacted"));
    record.redacted = true;
    let line = serde_json::to_string(&record).unwrap();
    assert!(line.ends_with(",\"redacted\":true}"), "{line}");
    assert!(parse(&line).unwrap().redacted);
}

#[test]
fn unknown_fields_are_ignored_at_every_level() {
    let line = r#"{"seq":2,"at":"t","type":"tool_outcome","later_field":1,"op":1,
        "status":"ok","reason":null,"error":null,"exit":null,"duration_ms":0,"result":"x",
        "capture":null,"touched":null,"process":{"pgid":1,"reaped":true,"ownership":"known",
        "later_field":[]},"edit":null,"envelope":null}"#;
    let RecordBody::ToolOutcome(outcome) = parse(line).unwrap().body else {
        panic!("not a tool outcome");
    };
    assert_eq!(outcome.status, ToolStatus::Ok);
    assert!(outcome.process.is_some_and(|p| p.reaped));
}

#[test]
fn unknown_record_types_are_refused() {
    assert!(parse(r#"{"seq":2,"at":"t","type":"from_the_future"}"#).is_err());
}

#[test]
fn a_required_field_cannot_be_missing() {
    assert!(parse(r#"{"seq":2,"at":"t","type":"title"}"#).is_err());
    assert!(parse(r#"{"at":"t","type":"title","text":"x"}"#).is_err());
}

#[test]
fn a_spilled_field_reads_as_a_reference_and_a_plain_one_as_inline() {
    let spilled = json!({"payload": "9-result", "bytes": 3, "hash": "c".repeat(64)});
    assert!(matches!(
        from_json::<Spill<String>>(spilled),
        Spill::Spilled(_)
    ));
    assert_eq!(
        from_json::<Spill<String>>(json!("text")),
        Spill::Inline("text".to_owned())
    );
    assert!(matches!(
        from_json::<Spill<JsonObject>>(json!({"payload": "not a key"})),
        Spill::Inline(_)
    ));
}

#[test]
fn payload_keys_cannot_leave_the_payload_directory() {
    for key in ["5-args", "12-block-3", "7-stdout", "7-attachment-0"] {
        assert!(PayloadKey::try_from(key.to_owned()).is_ok(), "{key}");
    }
    for key in [
        "",
        "5",
        "args",
        "5-",
        "-args",
        "5--args",
        "../5-args",
        "5-args/..",
        "5-ARGS",
        "5-args.tmp",
    ] {
        assert!(PayloadKey::try_from(key.to_owned()).is_err(), "{key}");
    }
}

#[test]
fn hashes_are_exactly_64_lowercase_hex_characters() {
    assert!(ContentHash::try_from("0f".repeat(32)).is_ok());
    assert!(ContentHash::try_from("0F".repeat(32)).is_err());
    assert!(ContentHash::try_from("0f".repeat(31)).is_err());
    assert!(ContentHash::try_from("g".repeat(64)).is_err());
}

#[test]
fn money_keeps_its_digits_and_refuses_a_tenth_fractional_digit() {
    assert_eq!(money("0.000000001").to_string(), "0.000000001");
    assert_eq!(money("1.50").to_string(), "1.50");
    for text in ["0.0000000001", "1e3", "", "one", "1.2.3"] {
        assert!(text.parse::<Money>().is_err(), "{text}");
    }
    assert_eq!(
        money("0.1").checked_add(money("0.2")),
        Some(money("0.3")),
        "decimal addition is exact"
    );
}

#[test]
fn money_reads_only_from_strings() {
    assert!(serde_json::from_value::<Money>(json!(0.1)).is_err());
}

#[test]
fn intents_and_inputs_are_synced_and_streamed_outcomes_are_not() {
    let synced = |body: &RecordBody| body.syncs_immediately();
    let tools = tool_bodies();
    let intent = tools
        .iter()
        .find(|b| matches!(b, RecordBody::ToolIntent(_)))
        .unwrap();
    assert!(synced(intent));
    let outcome = tools
        .iter()
        .find(|b| matches!(b, RecordBody::ToolOutcome(_)))
        .unwrap();
    assert!(!synced(outcome));
    let requests = request_bodies();
    assert!(synced(&requests[0]), "a reservation precedes the request");
    assert!(!synced(&requests[1]));
}
