//! Raw records preserve missing evidence without changing historical meaning.

use super::*;

fn raw_intent(evidence: &str, signals: &str) -> Vec<u8> {
    format!(
        r#"{{"seq":3,"at":"t","type":"tool_intent","op":2,"tool":"read_output",
        "args":{{}},"intent_hash":"{hash}","cwd":"/work/proj",
        "observed_absent":[],"sandbox":{{"applied":"none","network":false{signals}}},
        "read_execution":"in_process","env_policy":"{hash}","timeout_ms":10,
        "policy":1{evidence}}}"#,
        hash = ContentHash::of(b"{}").as_str(),
    )
    .into_bytes()
}

fn read_intent(bytes: &[u8]) -> ToolIntent {
    let record: Record = serde_json::from_slice(bytes).unwrap();
    let encoded = serde_json::to_vec(&record).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&encoded).unwrap(),
        serde_json::from_slice::<serde_json::Value>(bytes).unwrap(),
    );
    assert_eq!(serde_json::from_slice::<Record>(&encoded).unwrap(), record);
    let RecordBody::ToolIntent(intent) = record.body else {
        panic!("not an intent");
    };
    intent
}

#[test]
fn raw_read_evidence_keeps_omission_null_and_values_distinct() {
    let omitted = read_intent(&raw_intent("", ""));
    assert_eq!(omitted.preimage, None);
    assert_eq!(omitted.child, None);
    assert_eq!(omitted.child_budget_usd, None);
    assert_eq!(omitted.sandbox.signals_scoped, None);
    assert!(!omitted.has_read_shape());

    let nulls = read_intent(&raw_intent(
        r#", "preimage":null,"child":null,"child_budget_usd":null"#,
        r#", "signals_scoped":false"#,
    ));
    assert_eq!(nulls.preimage, Some(None));
    assert_eq!(nulls.child, Some(None));
    assert_eq!(nulls.child_budget_usd, Some(None));
    assert_eq!(nulls.sandbox.signals_scoped, Some(false));
    assert!(nulls.has_read_shape());

    let values = read_intent(&raw_intent(
        &format!(
            r#", "preimage":{{"path":"f","hash":"{}"}},
            "child":"019a6d0e-7c00-7000-8000-000000000002","child_budget_usd":"0.1""#,
            ContentHash::of(b"before").as_str(),
        ),
        r#", "signals_scoped":true"#,
    ));
    assert_eq!(
        values.preimage,
        Some(Some(Preimage {
            path: "f".to_owned(),
            hash: ContentHash::of(b"before"),
            mode: None,
        }))
    );
    assert_eq!(
        values.child,
        Some(Some(
            serde_json::from_str(r#""019a6d0e-7c00-7000-8000-000000000002""#,).unwrap()
        ))
    );
    assert_eq!(values.child_budget_usd, Some(Some(money("0.1"))));
    assert_eq!(values.sandbox.signals_scoped, Some(true));
    assert!(!values.has_read_shape());
}

#[test]
fn raw_signal_null_is_invalid_even_without_a_read_marker() {
    for marker in [true, false] {
        let raw = String::from_utf8(raw_intent("", r#", "signals_scoped":null"#)).unwrap();
        let raw = if marker {
            raw
        } else {
            raw.replace(r#""read_execution":"in_process","#, "")
        };
        assert!(serde_json::from_slice::<Record>(raw.as_bytes()).is_err());
    }
}

#[test]
fn raw_permission_evidence_keeps_omission_null_and_values_distinct() {
    for (evidence, rule, denial) in [
        ("", None, None),
        (
            r#", "rule":null,"deny_reason":null"#,
            Some(None),
            Some(None),
        ),
        (
            r#", "rule":{"policy":1,"index":0},"deny_reason":"protected_path""#,
            Some(Some(RuleRef {
                policy: Seq(1),
                index: 0,
            })),
            Some(Some(PolicyDenial::ProtectedPath)),
        ),
    ] {
        let raw = format!(
            r#"{{"seq":3,"at":"t","type":"permission_decided",
            "op":2,"decision":"deny","reason":"r","policy":1,
            "live_policy":{{"session":"019a6d0e-7c00-7000-8000-000000000001","seq":1}}
            {evidence}}}"#
        );
        let record: Record = serde_json::from_slice(raw.as_bytes()).unwrap();
        let encoded = serde_json::to_vec(&record).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&encoded).unwrap(),
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()
        );
        assert_eq!(serde_json::from_slice::<Record>(&encoded).unwrap(), record);
        let RecordBody::PermissionDecided(decided) = record.body else {
            panic!("not a decision");
        };
        assert_eq!(decided.rule, rule);
        assert_eq!(decided.deny_reason, denial);
    }
}

#[test]
fn a_preimage_mode_is_kept_when_recorded_and_absent_otherwise() {
    let hash = ContentHash::of(b"before");
    let preimage = |mode: &str| {
        format!(
            r#", "preimage":{{"path":"src/lib.rs","hash":"{}"{mode}}}"#,
            hash.as_str()
        )
    };
    for (mode, expected) in [
        ("", None),
        (r#","mode":"100644""#, Some(Mode::Regular)),
        (r#","mode":"100755""#, Some(Mode::Executable)),
    ] {
        let intent = read_intent(&raw_intent(&preimage(mode), ""));
        let Some(Some(recorded)) = intent.preimage else {
            panic!("no preimage");
        };
        assert_eq!(recorded.mode, expected);
    }
    for mode in [r#","mode":null"#, r#","mode":"100600""#, r#","mode":420"#] {
        let raw = raw_intent(&preimage(mode), "");
        assert!(serde_json::from_slice::<Record>(&raw).is_err(), "{mode}");
    }
}
