//! Canonical exclusions preserve historical presence and the policy's record budget.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::record::sim::{Fault, SimFs};
use crate::record::*;
use crate::redact::Redactor;

fn policy() -> Policy {
    serde_json::from_value(json!({"mode":"ask","rules":[],"deny_rules":[],
        "protected_paths":[],"sandbox":{"available":false,"kind":"none","reason":null},
        "no_sandbox_flag":false,"source":"initial","from_answer":null}))
    .unwrap()
}

fn exclusions(patterns: &[&str]) -> SecretExclusions {
    SecretExclusions::new(patterns.iter().map(|pattern| pattern.parse().unwrap()))
}

fn bound_policy(exclusions: Option<SecretExclusions>) -> Policy {
    let mut policy = Policy {
        secret_exclusions: exclusions,
        ..policy()
    };
    policy.protected_paths.push(String::new());
    let extra = policy
        .secret_exclusions
        .as_ref()
        .map_or(0, |value| serde_json::to_vec(value).unwrap().len());
    let used = serde_json::to_vec(&policy.rules).unwrap().len()
        + serde_json::to_vec(&policy.deny_rules).unwrap().len()
        + serde_json::to_vec(&policy.protected_paths).unwrap().len()
        + extra;
    let remaining = MAX_POLICY_LIST_BYTES - used;
    policy.protected_paths[0] = "\\".repeat(remaining / 2);
    if !remaining.is_multiple_of(2) {
        policy.protected_paths[0].push('x');
    }
    policy
}

fn create(redactor: Arc<Redactor>) -> (SimFs, Layout, Writer) {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    let layout = Layout::new(PathBuf::from("/data/sessions/policy"));
    let writer = Writer::create(
        Arc::new(fs.clone()),
        redactor,
        layout.clone(),
        NewSession {
            id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
            repository: "/work/proj".to_owned(),
            worktree: "/work/proj".to_owned(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    (fs, layout, writer)
}

#[test]
fn canonical_exclusion_sets_sort_sources_but_preserve_historical_presence() {
    let canonical = exclusions(&["PRIVATE/**", "a", "private/**"]);
    assert_eq!(
        serde_json::to_value(&canonical).unwrap(),
        json!(["a", "private/**"])
    );
    for field in [None, Some(SecretExclusions::default()), Some(canonical)] {
        let original = Policy {
            secret_exclusions: field,
            ..policy()
        };
        let value = serde_json::to_value(&original).unwrap();
        assert_eq!(
            value.get("secret_exclusions").is_none(),
            original.secret_exclusions.is_none()
        );
        assert_eq!(serde_json::from_value::<Policy>(value).unwrap(), original);
    }
}

#[test]
fn historical_arrays_reject_noncanonical_syntax_without_printing_pattern_text() {
    let bad = [
        json!(null),
        json!("private-canary"),
        json!({}),
        json!([4]),
        json!([null]),
        json!(["PRIVATE/**"]),
        json!(["z", "a"]),
        json!(["a", "a"]),
        json!(["private-canary/[invalid]"]),
        json!(["a**"]),
        json!(["x".repeat(4097)]),
    ];
    for field in bad {
        let mut value = serde_json::to_value(policy()).unwrap();
        value["secret_exclusions"] = field;
        let error = serde_json::from_value::<Policy>(value).unwrap_err();
        assert!(!error.to_string().contains("private-canary"));
    }
}

#[test]
fn encoded_four_list_budget_keeps_old_maximum_and_counts_empty_and_escaped_arrays() {
    for additions in [
        None,
        Some(SecretExclusions::default()),
        Some(exclusions(&["private\"/**", "é"])),
    ] {
        let mut at_bound = bound_policy(additions);
        assert_eq!(at_bound.validate_size(), Ok(()));
        let bytes = serde_json::to_vec(&at_bound).unwrap();
        assert!(bytes.len() < MAX_LINE_BYTES);
        assert_eq!(serde_json::from_slice::<Policy>(&bytes).unwrap(), at_bound);
        at_bound.protected_paths[0].push('x');
        assert_eq!(at_bound.validate_size(), Err(PolicyTooLarge));
        assert!(serde_json::from_slice::<Policy>(&serde_json::to_vec(&at_bound).unwrap()).is_err());
    }
    let mut at_bound = bound_policy(None);
    at_bound.secret_exclusions = Some(SecretExclusions::default());
    assert_eq!(
        at_bound.validate_size(),
        Err(PolicyTooLarge),
        "an empty array adds two bytes"
    );
    let many = SecretExclusions::new(
        (0..49).map(|index| format!("{index:03}{}", "x".repeat(4093)).parse().unwrap()),
    );
    assert_eq!(
        Policy {
            secret_exclusions: Some(many),
            ..policy()
        }
        .validate_size(),
        Err(PolicyTooLarge)
    );
}

#[test]
fn an_over_bound_policy_or_copy_refuses_before_io_without_damaging_the_writer() {
    let (fs, _, mut writer) = create(Arc::new(Redactor::new()));
    let mut too_large = bound_policy(Some(SecretExclusions::default()));
    too_large.protected_paths[0].push('x');
    let before = fs.snapshot();
    fs.plan(0, Fault::Fail);
    assert!(matches!(
        writer.append(RecordBody::Policy(too_large.clone())),
        Err(WriteError::InvalidPolicy(_))
    ));
    assert!(matches!(
        writer.append_policy_copy(&too_large, ConfigSource::ParentUpdate),
        Err(WriteError::InvalidPolicy(_))
    ));
    assert_eq!(fs.steps(), 0);
    assert_eq!(fs.snapshot(), before);
    assert_eq!(writer.next_seq(), Seq(2));
    assert!(writer.damage().is_none());
    fs.plan(usize::MAX, Fault::Fail);
    writer.append(RecordBody::Policy(policy())).unwrap();
}

#[test]
fn newly_known_exclusions_refuse_fresh_writes_but_history_and_copies_stay_verbatim() {
    let original = Policy {
        lowered_from: Some(PermissionMode::AutoEdit),
        secret_exclusions: Some(exclusions(&["private-canary"])),
        ..policy()
    };
    let (fs, layout, mut writer) = create(Arc::new(Redactor::new()));
    writer.append(RecordBody::Policy(original.clone())).unwrap();
    drop(writer);
    let mut redactor = Redactor::new();
    redactor.add_known_value("private-canary").unwrap();
    let redactor = Arc::new(redactor);
    let mut opened = open(Arc::new(fs.clone()), Arc::clone(&redactor), layout.clone()).unwrap();
    assert_eq!(opened.records[1].body, RecordBody::Policy(original.clone()));
    fs.plan(0, Fault::Fail);
    assert!(matches!(
        opened.writer.append(RecordBody::Policy(original.clone())),
        Err(WriteError::CredentialInExecutable)
    ));
    assert_eq!(fs.steps(), 0);
    fs.plan(usize::MAX, Fault::Fail);
    opened
        .writer
        .append_policy_copy(&original, ConfigSource::ParentUpdate)
        .unwrap();
    drop(opened);
    let reopened = open(Arc::new(fs), redactor, layout).unwrap();
    assert_eq!(
        reopened.records[2].body,
        RecordBody::Policy(Policy {
            source: ConfigSource::ParentUpdate,
            ..original
        })
    );
}

#[test]
fn corrupt_exclusions_or_policy_budget_precede_tail_repair_and_payload_collection() {
    let mut too_large = bound_policy(None);
    too_large.protected_paths[0].push('x');
    let mut malformed = serde_json::to_value(policy()).unwrap();
    malformed["secret_exclusions"] = json!(["UNKNOWN/**"]);
    for value in [serde_json::to_value(too_large).unwrap(), malformed] {
        let (fs, layout, writer) = create(Arc::new(Redactor::new()));
        drop(writer);
        let mut value = value;
        value["seq"] = json!(2);
        value["at"] = json!("2026-11-03T09:00:00.000Z");
        value["type"] = json!("policy");
        let mut bytes = fs.snapshot()[&layout.segment(1)].clone();
        serde_json::to_writer(&mut bytes, &value).unwrap();
        bytes.extend(b"\n{torn");
        fs.put(&layout.segment(1), &bytes);
        fs.put(&layout.repair_marker_tmp(), b"leftover");
        fs.put(
            &layout.payload(&PayloadKey::try_from("999-result".to_owned()).unwrap()),
            b"orphan",
        );
        let mut before = fs.snapshot();
        before.remove(&layout.lock());
        assert!(matches!(
            open(
                Arc::new(fs.clone()),
                Arc::new(Redactor::new()),
                layout.clone()
            ),
            Err(OpenError::Corrupt { .. })
        ));
        let mut after = fs.snapshot();
        after.remove(&layout.lock());
        assert_eq!(after, before);
    }
}

#[test]
fn lowered_mode_history_preserves_absence_and_valid_string_values() {
    let original = policy();
    assert_eq!(original.lowered_from, None);
    assert!(
        serde_json::to_value(&original)
            .unwrap()
            .get("lowered_from")
            .is_none()
    );
    let mut null = serde_json::to_value(&original).unwrap();
    null["lowered_from"] = serde_json::Value::Null;
    assert_eq!(serde_json::from_value::<Policy>(null).unwrap(), original);
    for mode in [
        PermissionMode::ReadOnly,
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
        PermissionMode::FullAuto,
    ] {
        let recorded = Policy {
            lowered_from: Some(mode),
            ..original.clone()
        };
        let value = serde_json::to_value(&recorded).unwrap();
        assert_eq!(value["lowered_from"], serde_json::to_value(mode).unwrap());
        assert_eq!(serde_json::from_value::<Policy>(value).unwrap(), recorded);
    }
}

#[test]
fn lowered_mode_rejects_unknown_non_string_and_duplicate_values() {
    for field in [
        json!("unknown"),
        json!(17),
        json!(true),
        json!([]),
        json!({"ask":null}),
    ] {
        let mut value = serde_json::to_value(policy()).unwrap();
        value["lowered_from"] = field;
        assert!(serde_json::from_value::<Policy>(value).is_err());
    }
    let mut duplicate = serde_json::to_string(&policy()).unwrap();
    duplicate.pop();
    duplicate.push_str(",\"lowered_from\":\"auto-edit\",\"lowered_from\":\"full-auto\"}");
    assert!(serde_json::from_str::<Policy>(&duplicate).is_err());
}
