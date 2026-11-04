//! Structural read evidence and optional intended file state.

use crate::record::*;
use serde_json::{Value, json};

pub(crate) fn intent() -> ToolIntent {
    ToolIntent {
        op: Seq(2),
        tool: "read_output".to_owned(),
        args: Spill::Inline(
            serde_json::from_value(json!({"op":1,"from_line":1,"to_line":1})).unwrap(),
        ),
        intent_hash: ContentHash::of(b"intent"),
        cwd: "/work/proj".to_owned(),
        preimage: Some(None),
        after: None,
        observed_absent: Vec::new(),
        sandbox: AppliedSandbox {
            applied: SandboxKind::None,
            network: false,
            signals_scoped: Some(false),
        },
        read_execution: Some(ReadExecution::InProcess),
        env_policy: ContentHash::of(b"{}"),
        timeout_ms: 30_000,
        policy: Seq(1),
        child: Some(None),
        child_budget_usd: Some(None),
    }
}

#[test]
fn marker_is_exact_and_historical_absence_stays_absent() {
    let original = intent();
    let value = serde_json::to_value(&original).unwrap();
    assert_eq!(value["read_execution"], "in_process");
    assert!(value.get("after").is_none());
    assert_eq!(
        serde_json::from_value::<ToolIntent>(value.clone()).unwrap(),
        original
    );
    let mut old = value.clone();
    old.as_object_mut().unwrap().remove("read_execution");
    let decoded: ToolIntent = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(decoded.read_execution, None);
    assert!(!decoded.has_read_shape());
    assert_eq!(serde_json::to_value(decoded).unwrap(), old);
    for marker in [
        Value::Null,
        json!("InProcess"),
        json!("subprocess"),
        json!({"in_process":null}),
        json!(true),
        json!({}),
    ] {
        let mut changed = value.clone();
        changed["read_execution"] = marker;
        assert!(serde_json::from_value::<ToolIntent>(changed).is_err());
    }
}

#[test]
fn intended_file_state_is_typed_and_never_erased_by_roundtrip() {
    for mode in [Mode::Regular, Mode::Executable, Mode::Symlink] {
        let mut original = intent();
        original.read_execution = None;
        original.tool = "edit".to_owned();
        original.after = Some(AfterImage {
            hash: ContentHash::of(b"after"),
            mode,
        });
        let mut value = serde_json::to_value(&original).unwrap();
        value["after"]["future_field"] = json!(true);
        assert_eq!(value["after"]["mode"], serde_json::to_value(mode).unwrap());
        let decoded: ToolIntent = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, original);
        assert!(!decoded.has_read_shape());
        original.read_execution = Some(ReadExecution::InProcess);
        original.tool = "read_output".to_owned();
        let read: ToolIntent =
            serde_json::from_value(serde_json::to_value(original).unwrap()).unwrap();
        assert!(read.after.is_some());
        assert!(!read.has_read_shape());
    }
    for after in [
        Value::Null,
        json!({}),
        json!({"hash":"a".repeat(64)}),
        json!({"hash":"short","mode":"100644"}),
        json!({"hash":"a".repeat(64),"mode":"100600"}),
        json!(["a".repeat(64), "100644"]),
        json!({"hash":"a".repeat(64),"mode":{"100644":null}}),
    ] {
        let mut changed = serde_json::to_value(intent()).unwrap();
        changed["after"] = after;
        assert!(serde_json::from_value::<ToolIntent>(changed).is_err());
    }
}
