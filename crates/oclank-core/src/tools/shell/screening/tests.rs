//! Direct screening tests supply metadata through the ordinary process-backend contract.

use super::*;
use crate::permissions::SecretExclusions;
use std::sync::atomic::Ordering;
mod fixture;
use fixture::{Backend, policy, prepare, rules, stop};

#[test]
fn source_order_unknown_positions_and_every_resolved_command_survive_preview() {
    let source = "/bin/good one \"$WORD\" three | /bin/other four >out; eval \"$TEXT\"";
    let backend = Backend::default();
    let prepared = prepare(source, policy(), &backend);
    let preview = prepared
        .review(&Redactor::new(), &policy(), &CommandRules::default())
        .unwrap();
    assert_eq!(prepared.execution_call().argv(), ["/bin/sh", "-c", source]);
    assert!(preview.contains(&serde_json::to_string(source).unwrap()));
    assert!(preview.contains(r#"args ["one",{"unresolved":[]},"three"]"#));
    assert!(preview.contains("2. \"/bin/other\" -> lookup"));
    assert!(preview.contains("3. unresolved execution (Indirect)"));
    assert!(preview.contains("lexical \"/work/out\""));
    assert!(preview.contains("Always is unavailable"));
    assert_eq!(backend.observations.load(Ordering::SeqCst), 3);
    prepared
        .review(&Redactor::new(), &policy(), &CommandRules::default())
        .unwrap();
    assert_eq!(
        backend.observations.load(Ordering::SeqCst),
        3,
        "recheck performed native I/O"
    );
}

#[test]
fn current_source_denies_cover_literal_pipeline_and_unknown_argument_predicates() {
    for source in [
        "/bin/other safe | /bin/good --danger",
        "/bin/good \"$SUBCOMMAND\"; /bin/other",
        "/bin/good safe \"$ARGUMENT\"; /bin/other",
    ] {
        let commands = rules(
            "version=1\n[[deny]]\nname='current'\nexecutable='/bin/good'\nsubcommands=['erase']\nany_arg=['--danger']",
        );
        let prepared = prepare(source, policy(), &Backend::default());
        let result = prepared.review(&Redactor::new(), &policy(), &commands);
        if source.contains("$SUBCOMMAND") || source.contains("$ARGUMENT") {
            assert!(
                matches!(
                    result,
                    Err(ScriptRefusal::Command {
                        decision: CommandDecision::UserDeny(12),
                        ..
                    })
                ),
                "{source}: {result:?}"
            );
        } else {
            assert!(result.is_ok(), "literal predicates must both hold");
            let commands = rules(
                "version=1\n[[deny]]\nname='current'\nexecutable='/bin/good'\nany_arg=['--danger']",
            );
            assert!(matches!(
                prepared.review(&Redactor::new(), &policy(), &commands),
                Err(ScriptRefusal::Command {
                    index: 1,
                    decision: CommandDecision::UserDeny(12)
                })
            ));
        }
    }
}

#[test]
fn unknown_words_never_bypass_floor_or_executable_denies_but_other_selectors_do_not_match() {
    for source in [
        "/bin/git push --force; /bin/good",
        "/bin/git status \"$ARGS\"; /bin/good",
    ] {
        let prepared = prepare(source, policy(), &Backend::default());
        assert!(matches!(
            prepared.review(&Redactor::new(), &policy(), &CommandRules::default()),
            Err(ScriptRefusal::Command {
                decision: CommandDecision::Floor(_),
                ..
            })
        ));
    }
    let prepared = prepare(
        "/bin/good \"$WORDS\"; /bin/other",
        policy(),
        &Backend::default(),
    );
    for source in [
        "version=1\n[[deny]]\nname='other'\nexecutable='/bin/other-command'",
        "version=1\n[[deny]]\nname='inactive'\nexecutable='/inactive'",
    ] {
        prepared
            .review(&Redactor::new(), &policy(), &rules(source))
            .unwrap();
    }
    let denied = rules("version=1\n[[deny]]\nname='executable'\nexecutable='/bin/good'");
    assert!(matches!(
        prepared.review(&Redactor::new(), &policy(), &denied),
        Err(ScriptRefusal::Command {
            decision: CommandDecision::UserDeny(12),
            ..
        })
    ));
}

#[test]
fn equal_policy_recheck_uses_fresh_companion_and_historical_json_never_supplies_authority() {
    let mut live = policy();
    live.deny_rules.push(crate::record::Rule(
        serde_json::from_value(serde_json::json!({
            "executable":"/bin/good", "subcommands":[], "name":"historical-only"
        }))
        .unwrap(),
    ));
    let prepared = prepare(
        "/bin/good safe; /bin/other",
        live.clone(),
        &Backend::default(),
    );
    prepared
        .review(&Redactor::new(), &live, &CommandRules::default())
        .unwrap();
    let current = rules("version=1\n[[deny]]\nname='actual-source'\nexecutable='/bin/good'");
    assert!(matches!(
        prepared.review(&Redactor::new(), &live, &current),
        Err(ScriptRefusal::Command {
            decision: CommandDecision::UserDeny(12),
            ..
        })
    ));
}

#[test]
fn lexical_redirection_roots_and_secret_union_are_independent_of_fresh_consent() {
    for source in [
        "/bin/good >out",
        "/bin/good >/dev/null",
        "/bin/good >\"$TARGET\"",
        "/bin/good >unresolved",
    ] {
        let prepared = prepare(source, policy(), &Backend::default());
        let preview = prepared
            .review(&Redactor::new(), &policy(), &CommandRules::default())
            .unwrap();
        if source.contains("$TARGET") {
            assert!(preview.contains("destination confinement is not established"));
        }
        if source.contains("unresolved") {
            assert!(preview.contains("PermissionDenied"));
        }
    }
    let prepared = prepare("/bin/good >/outside/result", policy(), &Backend::default());
    assert!(matches!(
        prepared.review(&Redactor::new(), &policy(), &CommandRules::default()),
        Err(ScriptRefusal::OutsideRedirection { index: 0 })
    ));
    let mut secret = policy();
    secret.secret_exclusions = Some(SecretExclusions::new(["held/**".parse().unwrap()]));
    for (snapshot, live) in [(secret.clone(), policy()), (policy(), secret)] {
        let prepared = prepare("/bin/good >held/output", snapshot, &Backend::default());
        assert!(matches!(
            prepared.review(&Redactor::new(), &live, &CommandRules::default()),
            Err(ScriptRefusal::SecretRedirection { index: 0 })
        ));
    }
}

#[test]
fn protected_redirection_is_disclosed_and_asks_instead_of_becoming_a_global_deny() {
    let mut protected = policy();
    protected.protected_paths.push("held/**".into());
    for (snapshot, live) in [(protected.clone(), policy()), (policy(), protected)] {
        let prepared = prepare("/bin/good >held/output", snapshot, &Backend::default());
        let preview = prepared
            .review(&Redactor::new(), &live, &CommandRules::default())
            .unwrap();
        assert!(preview.contains("protected location (fresh consent required)"));
    }
}

#[test]
fn descriptor_operations_and_unresolved_execution_are_not_fabricated_path_observations() {
    let backend = Backend::default();
    let prepared = prepare(
        "missing arg 2>&1; \"$PROGRAM\" arg >\"$TARGET\"",
        policy(),
        &backend,
    );
    let preview = prepared
        .review(&Redactor::new(), &policy(), &CommandRules::default())
        .unwrap();
    assert!(preview.contains("unresolved lookup \"missing\""));
    assert!(preview.contains("descriptor operation; no pathname destination"));
    assert!(preview.contains("unresolved execution (Dynamic)"));
    assert_eq!(backend.observations.load(Ordering::SeqCst), 1);
}

#[test]
fn credential_priority_and_complete_preview_refusal_precede_consent() {
    let source = "/bin/git push --force; /bin/good";
    let backend = Backend {
        canonical: Some("/held-fixture-credential/git".into()),
        ..Backend::default()
    };
    let prepared = prepare(source, policy(), &backend);
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-fixture-credential").unwrap();
    assert!(matches!(
        prepared.review(&redactor, &policy(), &CommandRules::default()),
        Err(ScriptRefusal::Credential)
    ));
    let prepared = prepare("/bin/good safe; /bin/other", policy(), &Backend::default());
    redactor.add_known_value("Not sandboxed").unwrap();
    assert!(matches!(
        prepared.review(&redactor, &policy(), &CommandRules::default()),
        Err(ScriptRefusal::Preview)
    ));
    let backend = Backend {
        canonical: Some(format!("/bin/{}", "x".repeat(4000))),
        ..Backend::default()
    };
    let prepared = prepare(&"/bin/good;".repeat(40), policy(), &backend);
    assert!(matches!(
        prepared.review(&Redactor::new(), &policy(), &CommandRules::default()),
        Err(ScriptRefusal::Preview)
    ));
}

#[test]
fn literal_conversion_and_stopped_preparation_never_observe_or_dispatch() {
    let backend = Backend::default();
    let input = ScriptInput::parse("/bin/good", 5, &Redactor::new()).unwrap();
    assert!(matches!(
        PreparedScript::prepare(input, Arc::new(policy()), &backend, &stop()),
        Err(ScriptRefusal::Literal)
    ));
    let stopped = Stop::new(
        tokio_util::sync::CancellationToken::new(),
        std::time::Instant::now(),
    );
    let input = ScriptInput::parse("/bin/good; /bin/other", 5, &Redactor::new()).unwrap();
    assert!(matches!(
        PreparedScript::prepare(input, Arc::new(policy()), &backend, &stopped),
        Err(ScriptRefusal::Stopped(_))
    ));
    assert_eq!(backend.observations.load(Ordering::SeqCst), 0);
}

#[test]
fn uncertain_working_directory_never_claims_relative_redirection_containment() {
    for source in [
        "cd /outside; /bin/good >out",
        "f() { /bin/good >out; }; f",
        "for x in one two; do /bin/good >out; cd /outside; done",
        "while /bin/good >out; do cd /outside; done",
        "until /bin/good >out; do cd /outside; done",
    ] {
        let backend = Backend::default();
        let prepared = prepare(source, policy(), &backend);
        let preview = prepared
            .review(&Redactor::new(), &policy(), &CommandRules::default())
            .unwrap();
        assert!(
            preview.contains("destination confinement is not established"),
            "{source}: {preview}"
        );
        assert!(!preview.contains("lexical \"/work/out\""), "{source}");
        assert_eq!(backend.observations.load(Ordering::SeqCst), 0, "{source}");
    }
    let stable = prepare("/bin/good >out; /bin/other", policy(), &Backend::default());
    assert!(
        stable
            .review(&Redactor::new(), &policy(), &CommandRules::default())
            .unwrap()
            .contains("lexical \"/work/out\"")
    );
    let outside = prepare(
        "cd /outside; /bin/good >/outside/out",
        policy(),
        &Backend::default(),
    );
    assert!(matches!(
        outside.review(&Redactor::new(), &policy(), &CommandRules::default()),
        Err(ScriptRefusal::OutsideRedirection { index: 0 })
    ));
}

#[test]
fn text_never_consults_allow_rows_and_requires_an_eligible_snapshot_mode() {
    let allows = rules("version=1\n[[rule]]\nname='allow'\nexecutable='/bin/good'\neffect='read'");
    assert_eq!(allows.allows().len(), 1);
    for mode in [
        crate::record::PermissionMode::Ask,
        crate::record::PermissionMode::AutoEdit,
        crate::record::PermissionMode::ReadOnly,
        crate::record::PermissionMode::FullAuto,
    ] {
        let mut snapshot = policy();
        snapshot.mode = mode;
        let prepared = prepare("/bin/good safe; /bin/other", snapshot, &Backend::default());
        let review = prepared.review(&Redactor::new(), &policy(), &allows);
        match mode {
            crate::record::PermissionMode::Ask | crate::record::PermissionMode::AutoEdit => {
                assert!(
                    review
                        .unwrap()
                        .contains("Asks every time. Always is unavailable")
                );
            }
            crate::record::PermissionMode::ReadOnly | crate::record::PermissionMode::FullAuto => {
                assert!(matches!(review, Err(ScriptRefusal::Mode)));
            }
        }
    }
}

#[test]
fn escaped_record_size_may_refuse_a_preview_that_fits_as_display_text() {
    let source = format!("/bin/good '{}';", "\u{1}".repeat(5000));
    let prepared = prepare(&source, policy(), &Backend::default());
    assert!(matches!(
        prepared.review(&Redactor::new(), &policy(), &CommandRules::default()),
        Err(ScriptRefusal::Preview)
    ));
    let source = format!("/bin/good '{}';", "\u{1}".repeat(4000));
    let prepared = prepare(&source, policy(), &Backend::default());
    let preview = prepared
        .review(&Redactor::new(), &policy(), &CommandRules::default())
        .unwrap();
    assert!(preview.len() < crate::record::MAX_INLINE_BYTES);
    assert!(serde_json::to_vec(&preview).unwrap().len() - 2 <= crate::record::MAX_INLINE_BYTES);
}

#[test]
fn function_entry_uncertainty_survives_nested_command_substitutions() {
    for source in [
        "f() { /bin/printf '%s' \"$(/bin/true >out)\"; }; cd /; f",
        "f() { /bin/printf '%s' \"$(/bin/printf '%s' \"$(/bin/true >out)\")\"; }; cd /; f",
        "f() { (/bin/printf '%s' \"$(/bin/true >out)\"); }; cd /; f",
    ] {
        let backend = Backend::default();
        let prepared = prepare(source, policy(), &backend);
        let preview = prepared
            .review(&Redactor::new(), &policy(), &CommandRules::default())
            .unwrap();
        assert!(
            preview.contains("destination confinement is not established"),
            "{source}: {preview}"
        );
        assert!(!preview.contains("lexical \"/work/out\""), "{source}");
        assert_eq!(backend.observations.load(Ordering::SeqCst), 0, "{source}");
    }
    let stable = prepare(
        "f() { /bin/true >out; }; /bin/good >stable",
        policy(),
        &Backend::default(),
    );
    assert!(
        stable
            .review(&Redactor::new(), &policy(), &CommandRules::default())
            .unwrap()
            .contains("lexical \"/work/stable\"")
    );
    let outside = prepare(
        "f() { /bin/printf '%s' \"$(/bin/true >/outside/out)\"; }; cd /; f",
        policy(),
        &Backend::default(),
    );
    assert!(matches!(
        outside.review(&Redactor::new(), &policy(), &CommandRules::default()),
        Err(ScriptRefusal::OutsideRedirection { index: 0 })
    ));
}
