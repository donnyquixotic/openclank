//! Withholding is a normal yes/no disposition and never a partial proposal.

use super::*;
use crate::permissions::{CommandSelector, CurrentDeny};

#[test]
fn mandatory_forms_and_current_denies_are_checked_before_generation() {
    for name in ["sh", "env", "git", "git-lfs", "watch"] {
        let mut input = Inputs::new(&["reset"]);
        input.names[0] = name;
        assert!(matches!(
            input.with_view(|view| Proposal::generate(
                &Redactor::new(),
                &policy(),
                &policy(),
                view,
                &[]
            )),
            Err(Withheld::Decision)
        ));
    }
    let input = Inputs::new(&[]);
    let selector = CommandSelector::compile(input.canonical).unwrap();
    let row = CurrentDeny {
        index: 12,
        selector: Some(&selector),
        subcommands: &[],
        any_arg: None,
    };
    assert!(matches!(
        input.with_view(|view| Proposal::generate(
            &Redactor::new(),
            &policy(),
            &policy(),
            view,
            &[row]
        )),
        Err(Withheld::Decision)
    ));
}

#[test]
fn protected_outside_git_secret_and_unavailable_paths_cannot_produce_an_always_proposal() {
    for value in [
        ".oclank",
        ".",
        ".oclank/config.toml",
        ".oclank/worktrees/child",
        "/outside/file",
        ".env",
    ] {
        let input = Inputs::new(&[value]);
        assert!(
            input
                .with_view(|view| Proposal::generate(
                    &Redactor::new(),
                    &policy(),
                    &policy(),
                    view,
                    &[]
                ))
                .is_err(),
            "{value}"
        );
    }
    for snapshot_protection in [true, false] {
        let mut snapshot = policy();
        let mut live = policy();
        if snapshot_protection {
            snapshot.protected_paths.push("kept/**".into());
        } else {
            live.protected_paths.push("kept/**".into());
        }
        let input = Inputs::new(&["kept/file"]);
        assert!(matches!(
            input.with_view(|view| Proposal::generate(
                &Redactor::new(),
                &snapshot,
                &live,
                view,
                &[]
            )),
            Err(Withheld::Mismatch)
        ));
    }
    let mut input = Inputs::new(&["metadata/file"]);
    input
        .paths
        .iter_mut()
        .find(|(value, _)| value == "metadata/file")
        .unwrap()
        .1
        .git = false;
    assert!(matches!(
        input.with_view(|view| Proposal::generate(
            &Redactor::new(),
            &policy(),
            &policy(),
            view,
            &[]
        )),
        Err(Withheld::Mismatch)
    ));
    input.unavailable.push("metadata/file".into());
    assert!(matches!(
        input.with_view(|view| Proposal::generate(
            &Redactor::new(),
            &policy(),
            &policy(),
            view,
            &[]
        )),
        Err(Withheld::Mismatch)
    ));
}

#[test]
fn unrepresentable_singletons_options_subcommands_and_missing_value_facts_withhold() {
    for words in [
        vec!["--bad name"],
        vec!["-v", "-vf"],
        vec![""],
        vec!["--", "-x"],
    ] {
        let input = Inputs::new(&words);
        assert!(
            input
                .with_view(|view| Proposal::generate(
                    &Redactor::new(),
                    &policy(),
                    &policy(),
                    view,
                    &[]
                ))
                .is_err(),
            "{words:?}"
        );
    }
    for component in ["a*b", "a?b", "a:b", "a[b]", "a$b"] {
        let mut input = Inputs::new(&[]);
        input.components = Some(vec![component.as_bytes().to_vec()]);
        assert!(
            input
                .with_view(|view| Proposal::generate(
                    &Redactor::new(),
                    &policy(),
                    &policy(),
                    view,
                    &[]
                ))
                .is_err(),
            "{component}"
        );
    }
    let mut input = Inputs::new(&["--color="]);
    input.candidates.retain(|value| !value.is_empty());
    assert!(matches!(
        input.with_view(|view| Proposal::generate(
            &Redactor::new(),
            &policy(),
            &policy(),
            view,
            &[]
        )),
        Err(Withheld::Mismatch)
    ));
}

#[test]
fn credentials_and_preview_warning_collisions_never_produce_a_rewritten_rule() {
    let input = Inputs::new(&["held-fixture-credential"]);
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-fixture-credential").unwrap();
    assert!(matches!(
        input.with_view(|view| Proposal::generate(&redactor, &policy(), &policy(), view, &[])),
        Err(Withheld::Decision)
    ));
    let input = Inputs::new(&[]);
    redactor
        .add_known_value("Save this rule for this repository")
        .unwrap();
    assert!(matches!(
        input.with_view(|view| Proposal::generate(&redactor, &policy(), &policy(), view, &[])),
        Err(Withheld::Preview)
    ));
}

#[test]
fn current_policy_headroom_and_encoded_preview_bounds_are_required() {
    let input = Inputs::new(&[]);
    let proposal = input.generate();
    let mut filler = proposal.rule().clone();
    filler.0.insert("name".into(), json!("noop"));
    filler.0.insert("executable".into(), json!("/usr/bin/noop"));
    let mut live = policy();
    let maximum_rows =
        crate::record::MAX_POLICY_LIST_BYTES / serde_json::to_vec(&filler).unwrap().len() + 1;
    for _ in 0..maximum_rows {
        live.rules.push(filler.clone());
        if live.validate_size().is_err() {
            live.rules.pop();
            break;
        }
    }
    live.validate_size().unwrap();
    assert!(matches!(
        input.with_view(|view| Proposal::generate(&Redactor::new(), &policy(), &live, view, &[])),
        Err(Withheld::Headroom(_))
    ));
    for value in [
        "x".repeat(MAX_INLINE_BYTES),
        "\"".repeat(MAX_INLINE_BYTES / 3),
    ] {
        let rule = Rule(JsonObject::from_iter([(
            "preview-bound".into(),
            json!(value),
        )]));
        assert!(matches!(
            preview(&Redactor::new(), &rule),
            Err(Withheld::Preview)
        ));
    }
}

#[test]
fn a_compiler_valid_rule_is_withheld_when_held_path_facts_prevent_its_self_match() {
    let input = Inputs::new(&["--out=/outside/new"]);
    input.with_view(|view| {
        let parsed = ParsedAllowRule::decode(fields(view).unwrap()).unwrap();
        let projected = DecodedSource::proposed_rule(parsed)
            .screen_credentials(&Redactor::new())
            .unwrap()
            .project_literals(&Redactor::new(), |literal, _| {
                Ok::<_, Infallible>(LiteralProjection::Present(literal.as_str().to_owned()))
            })
            .unwrap();
        let compiled = CommandRules::from_sources(None, Some(&projected), None).unwrap();
        assert_eq!(compiled.allows().len(), 1);
        assert_eq!(projected.rules[0].0["options"]["allow"], json!(["--out=*"]));
        assert_eq!(
            command_decision(&Redactor::new(), &policy(), &policy(), view, &[]).unwrap(),
            CommandDecision::Ask(None)
        );
        assert!(
            first_command_allow(
                &Redactor::new(),
                &policy(),
                &policy(),
                view,
                compiled.allows()
            )
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            Proposal::generate(&Redactor::new(), &policy(), &policy(), view, &[]),
            Err(Withheld::Mismatch)
        ));
    });
}

#[test]
fn escaped_credentials_in_rule_values_are_withheld_before_prose_wrapping() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-fixture-credential").unwrap();
    let input = Inputs::new(&[r"\u0068eld-fixture-credential"]);
    input.with_view(|view| {
        assert_eq!(
            command_decision(&redactor, &policy(), &policy(), view, &[]).unwrap(),
            CommandDecision::Ask(None)
        );
        assert!(matches!(
            Proposal::generate(&redactor, &policy(), &policy(), view, &[]),
            Err(Withheld::Preview)
        ));
    });
}

#[test]
fn noncredential_escapes_and_plain_values_keep_the_exact_rule_and_preview() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-fixture-credential").unwrap();
    for word in [
        r"\u0068eld-fixture-example",
        r"\u0061pply",
        "plain-subcommand",
    ] {
        let input = Inputs::new(&[word]);
        let proposal = input
            .with_view(|view| Proposal::generate(&redactor, &policy(), &policy(), view, &[]))
            .unwrap();
        assert_eq!(proposal.rule().0["subcommands"], json!([word]));
        let serialized = serde_json::to_string_pretty(proposal.rule()).unwrap();
        assert!(!presentation_withheld(&redactor, &serialized));
        assert!(proposal.preview().contains(&serialized));
        assert_self_match(&input, &proposal);
    }
}
