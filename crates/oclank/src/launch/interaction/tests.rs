use super::*;
use oclank_core::record::{PermissionMode, Rule};
use serde_json::json;
use std::io::Cursor;

fn loss() -> (Relaxation, Restrictions) {
    (
        Relaxation {
            deny: vec![Rule(
                json!({"name":"kept","executable":"/missing/tool","subcommands":[]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )],
            protected_paths: vec!["first".into(), "second".into()],
            max_mode: Some(PermissionMode::Ask),
        },
        Restrictions::from_source(None),
    )
}

#[test]
fn headless_lists_every_loss_without_reading_an_answer() {
    let mut input = Cursor::new(b"yes\n".to_vec());
    let mut output = Vec::new();
    let (mut loss, mut target) = loss();
    target.deny = vec![Rule(
        json!({"name":"remaining-rule","executable":"/missing/remaining"})
            .as_object()
            .unwrap()
            .clone(),
    )];
    target.protected_paths = vec!["remaining-path".into()];
    loss.deny[0].0.insert("name".into(), json!("kept\u{9b}2J"));
    assert!(matches!(
        confirm(
            Interaction::Headless,
            &mut input,
            &mut output,
            &loss,
            &target,
            &Redactor::new()
        )
        .unwrap(),
        Consent::Headless
    ));
    assert_eq!(input.position(), 0);
    let text = String::from_utf8(output).unwrap();
    assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
    for member in [
        "kept",
        "first",
        "second",
        "ask",
        "full-auto",
        "remaining-rule",
        "remaining-path",
    ] {
        assert!(text.contains(member));
    }
}

#[test]
fn terminal_consent_defaults_to_no_and_only_explicit_yes_accepts() {
    let (loss, target) = loss();
    for answer in ["", "\n", "n\n", "anything\n", "yes\n"] {
        let result = confirm(
            Interaction::Terminal,
            &mut Cursor::new(answer),
            &mut Vec::new(),
            &loss,
            &target,
            &Redactor::new(),
        )
        .unwrap();
        assert_eq!(matches!(result, Consent::Accepted), answer == "yes\n");
    }
}

#[test]
fn ignored_key_warnings_are_screened_escaped_and_bounded_whole() {
    let mut redactor = Redactor::new();
    let key = "fixture-ignored-key-credential";
    redactor.add_known_value(key).unwrap();
    let controlled = "fixture-key\u{9b}2J";
    redactor.add_known_value(controlled).unwrap();
    for key in [
        key.to_owned(),
        controlled.into(),
        "é".repeat(400),
        "\u{1b}[31m".into(),
        "\u{9b}2J".into(),
        "\u{9d}0;title\u{9c}".into(),
    ] {
        let line = diagnostic_line(&Diagnostic::IgnoredProjectKey(key), &redactor).unwrap();
        assert!(line.len() <= 256);
        assert!(!line.contains("fixture-ignored-key-credential"));
        assert!(!line.contains("fixture-key"));
        assert!(!line.chars().any(|c| c.is_control() && c != '\n'));
    }
}
