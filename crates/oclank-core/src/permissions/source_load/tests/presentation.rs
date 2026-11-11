use super::*;
use crate::redact::{Redactor, WITHHELD_MESSAGE};

#[test]
fn questions_show_independent_losses_complete_targets_and_deferred_exclusions() {
    let mut prompt = question(Activity::Active);
    prompt.current.restrictions.loss.deny = vec![deny("lost-current-rule")];
    prompt.current.restrictions.loss.protected_paths = vec!["lost-current-path".into()];
    prompt.current.restrictions.loss.max_mode = Some(PermissionMode::Ask);
    prompt.current.restrictions.target.deny = vec![deny("current-target-rule")];
    prompt.current.restrictions.target.protected_paths = vec!["current-target-path".into()];
    prompt.current.restrictions.target.max_mode = PermissionMode::AutoEdit;
    prompt.project.loss.deny = vec![deny("lost-project-rule")];
    prompt.project.loss.protected_paths = vec!["lost-project-path".into()];
    prompt.project.target.deny = vec![deny("project-target-rule")];
    prompt.project.target.protected_paths = vec!["project-target-path".into()];
    let display = question_display(&prompt, &Redactor::new()).unwrap();
    for member in [
        "lost-current-rule",
        "lost-current-path",
        "current-target-rule",
        "current-target-path",
        "lost-project-rule",
        "lost-project-path",
        "project-target-rule",
        "project-target-path",
        "old/**",
        "kept/**",
        "ask -> auto-edit",
        "after the current turn",
    ] {
        assert!(display.contains(member), "missing {member}: {display}");
    }
    let current = display
        .find("Complete Current target restrictions:")
        .unwrap();
    let project = display
        .find("Complete Project target restrictions:")
        .unwrap();
    assert!(current < display.find("current-target-rule").unwrap());
    assert!(display.find("current-target-path").unwrap() < project);
    assert!(project < display.find("project-target-rule").unwrap());
    assert!(display[project..].contains("Target permission cap: full-auto"));
    prompt.exclusions_acknowledged = true;
    assert!(
        question_display(&prompt, &Redactor::new())
            .unwrap()
            .contains("accepted earlier")
    );
    let mut safe = prompt;
    safe.activity = Activity::SafeBoundary;
    safe.current.target = SecretExclusions::default();
    let display = question_display(&safe, &Redactor::new()).unwrap();
    assert!(!display.contains("after the current turn"));
    assert!(display.contains("No configured exclusion patterns."));
}

#[test]
fn raw_rule_keys_nested_values_and_paths_are_screened_before_json_escaping() {
    let controlled = format!("fixture-secret{}tail", char::from(0x1b_u8));
    let mut redactor = Redactor::new();
    redactor.add_known_value(&controlled).unwrap();
    let encoded = serde_json::to_string(&controlled).unwrap();
    let controlled = encoded[1..encoded.len() - 1].to_owned();
    let top_key = Rule(serde_json::Map::from_iter([(
        controlled.clone(),
        json!(true),
    )]));
    let nested_key = Rule(serde_json::Map::from_iter([(
        "extra".into(),
        serde_json::Value::Object(serde_json::Map::from_iter([(
            controlled.clone(),
            json!(true),
        )])),
    )]));
    let nested_value = Rule(
        json!({"extra":[{"value":controlled}]})
            .as_object()
            .unwrap()
            .clone(),
    );
    let mut prompt = question(Activity::Active);
    prompt.current.restrictions.loss.deny =
        vec![top_key.clone(), nested_key.clone(), nested_value.clone()];
    prompt.current.restrictions.target.deny = vec![top_key, nested_key, nested_value];
    prompt.current.restrictions.loss.protected_paths = vec![controlled.clone()];
    prompt.current.restrictions.target.protected_paths = vec![controlled.clone()];
    prompt.project = prompt.current.restrictions.clone();
    let display = question_display(&prompt, &redactor).unwrap();
    assert!(
        !display.contains("fixture-secret"),
        "raw secrets must be withheld before encoding: {display}"
    );
    assert!(display.contains(WITHHELD_MESSAGE));
    assert!(!display.chars().any(|c| c.is_control() && c != '\n'));
    let diagnostic =
        diagnostic_display(&Diagnostic::IgnoredProjectKey(controlled), &redactor).unwrap();
    assert!(!diagnostic.contains("fixture-secret"));
    assert!(diagnostic.len() <= 256);
}

#[test]
fn untrusted_controls_are_escaped_and_credential_patterns_are_withheld() {
    let canary = "fixture-exclusion-credential";
    let mut redactor = Redactor::new();
    redactor.add_known_value(canary).unwrap();
    let mut prompt = question(Activity::Active);
    prompt.current.removed = exclusions(&[canary]);
    prompt.current.target = exclusions(&[canary]);
    prompt.project.target.protected_paths = vec![format!("ordinary{}2J", char::from(0x9b_u8))];
    let display = question_display(&prompt, &redactor).unwrap();
    assert!(!display.contains(canary));
    assert!(display.contains(WITHHELD_MESSAGE));
    assert!(!display.chars().any(|c| c.is_control() && c != '\n'));
    assert!(display.contains("ordinary"));
}
