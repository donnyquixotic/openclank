use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::json;

use super::*;

pub(crate) mod canonical;
mod presence;
mod samples;

use samples::{from_json, header, money, sample_records};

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
fn a_decision_without_a_deny_reason_still_reads() {
    let line = r#"{"seq":2,"at":"t","type":"permission_decided","op":2,"decision":"deny",
        "rule":null,"reason":"r","policy":1,"live_policy":{"session":
        "019a6d0e-7c00-7000-8000-000000000001","seq":1}}"#;
    let RecordBody::PermissionDecided(decided) = parse(line).unwrap().body else {
        panic!("not a decision");
    };
    assert_eq!(decided.deny_reason, None);
    let with_reason = line.replace(
        r#""rule":null"#,
        r#""rule":null,"deny_reason":"protected_path""#,
    );
    let RecordBody::PermissionDecided(decided) = parse(&with_reason).unwrap().body else {
        panic!("not a decision");
    };
    assert_eq!(decided.deny_reason, Some(Some(PolicyDenial::ProtectedPath)));
}

#[test]
fn a_string_field_reads_as_inline_text_or_as_a_reference() {
    let reference = json!({"payload": "9-result", "bytes": 3, "hash": "c".repeat(64)});
    assert!(matches!(
        from_json::<Spill<String>>(reference),
        Spill::Spilled(_)
    ));
    assert_eq!(
        from_json::<Spill<String>>(json!("text")),
        Spill::Inline("text".to_owned())
    );
}

#[test]
fn an_object_shaped_like_a_reference_reads_as_a_reference() {
    let hash = "c".repeat(64);
    for reference in [
        json!({"payload": "9-args", "bytes": 3, "hash": hash}),
        json!({"payload": "9-args", "bytes": 3, "hash": hash, "later_field": 1}),
    ] {
        assert!(matches!(
            from_json::<Spill<JsonObject>>(reference.clone()),
            Spill::Spilled(_)
        ));
        assert!(matches!(
            from_json::<Spill<serde_json::Value>>(reference),
            Spill::Spilled(_)
        ));
    }
}

#[test]
fn an_object_that_is_not_a_valid_reference_reads_as_inline() {
    for object in [
        json!({"payload": "not a key", "bytes": 3, "hash": "c".repeat(64)}),
        json!({"payload": "9-args", "bytes": 3}),
        json!({"payload": "9-args", "bytes": 3, "hash": "short"}),
    ] {
        assert!(matches!(
            from_json::<Spill<JsonObject>>(object),
            Spill::Inline(_)
        ));
    }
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
fn money_addition_never_rounds_inside_the_range() {
    let largest = money("999999999999999999.999999999");
    let smallest = money("0.000000001");
    assert_eq!(
        money("999999999999999998.999999999").checked_add(money("1")),
        Some(largest)
    );
    assert_eq!(largest.checked_add(smallest), None);
    assert_eq!(largest.checked_add(largest), None);
    assert_eq!(
        largest.checked_add(money("-0.000000001")),
        Some(money("999999999999999999.999999998"))
    );
}

#[test]
fn money_subtraction_is_exact_and_stays_in_the_range() {
    let largest = money("999999999999999999.999999999");
    assert_eq!(money("0.3").checked_sub(money("0.1")), Some(money("0.2")));
    assert_eq!(money("1").checked_sub(money("3")), Some(money("-2")));
    assert_eq!(largest.checked_sub(money("-0.000000001")), None);
    assert_eq!(
        money("-999999999999999999.999999999").checked_sub(money("0.000000001")),
        None
    );
    assert_eq!(
        largest.checked_sub(money("0.000000001")),
        Some(money("999999999999999999.999999998"))
    );
}

#[test]
fn money_beyond_the_range_is_refused() {
    assert!("1000000000000000000".parse::<Money>().is_err());
    assert!("-1000000000000000000".parse::<Money>().is_err());
    assert!("-999999999999999999.999999999".parse::<Money>().is_ok());
    assert!("7922816251426433759354395033.5".parse::<Money>().is_err());
}

#[test]
fn money_reads_only_from_strings() {
    assert!(serde_json::from_value::<Money>(json!(0.1)).is_err());
}

#[test]
fn every_record_type_has_its_durability_class() {
    const SYNCED: [&str; 20] = [
        "header",
        "segment_closed",
        "repair",
        "user_input",
        "policy",
        "bindings",
        "approval_answered",
        "tool_intent",
        "process_started",
        "request_reserved",
        "checkpoint",
        "undo_intent",
        "undo_outcome",
        "compaction_started",
        "compaction",
        "reconciled",
        "resumed",
        "turn_started",
        "turn_finished",
        "shutdown",
    ];
    const DEFERRED: [&str; 10] = [
        "error",
        "title",
        "command",
        "request_outcome",
        "model_output",
        "tool_call",
        "permission_decided",
        "approval_requested",
        "tool_outcome",
        "compaction_failed",
    ];
    let mut seen = BTreeSet::new();
    for record in sample_records() {
        let line = serde_json::to_value(&record).unwrap();
        let kind = line["type"].as_str().unwrap().to_owned();
        let synced = record.body.syncs_immediately();
        assert_eq!(synced, SYNCED.contains(&kind.as_str()), "{kind}");
        assert_eq!(!synced, DEFERRED.contains(&kind.as_str()), "{kind}");
        seen.insert(kind);
    }
    assert_eq!(
        seen.len(),
        SYNCED.len() + DEFERRED.len(),
        "a type has no sample"
    );
}

#[test]
fn a_sandbox_recorded_without_signal_scoping_reads_as_unscoped() {
    let applied: AppliedSandbox =
        serde_json::from_value(json!({"applied": "landlock", "network": false})).unwrap();
    assert_eq!(applied.signals_scoped, None);
}

#[test]
fn a_declined_closure_names_its_reason_and_an_older_policy_reads_without_one() {
    let mut policy: Policy = from_json(json!({
        "mode": "ask", "rules": [], "deny_rules": [], "protected_paths": [],
        "sandbox": {"available": true, "kind": "landlock", "reason": null},
        "no_sandbox_flag": false, "source": "always_answer",
        "from_answer": {"session": "019a6d0e-7c00-7000-8000-000000000001", "seq": 4}
    }));
    assert_eq!(policy.declined, None);
    policy.declined = Some(GrantDecline::NoRoom);
    let line = serde_json::to_string(&policy).unwrap();
    assert!(line.contains(r#""declined":"no_room""#), "{line}");
}
