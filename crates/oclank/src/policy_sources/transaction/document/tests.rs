use super::*;
use oclank_core::permissions::LiteralProjection;
use serde_json::json;

fn source(kind: SourceKind, text: &str) -> ProjectedSource {
    SourceEnvelope::parse(kind, Some(format!("version=1\n{text}").as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&Redactor::new())
        .unwrap()
        .project_literals(&Redactor::new(), |_, _| {
            Ok::<_, std::io::Error>(LiteralProjection::Absent)
        })
        .unwrap()
}

fn deny(name: &str) -> Rule {
    Rule(
        json!({"name":name,"executable":"./bin/*","subcommands":[]})
            .as_object()
            .unwrap()
            .clone(),
    )
}

#[test]
fn repository_and_baseline_round_trips_keep_complete_fields_order_and_duplicates() {
    let input = source(
        SourceKind::Repository,
        "protected_paths=['z/**','a/**','z/**','b/**']\nsecret_exclusions=['cache/**','logs/**']\n[[rule]]\nname='z'\nexecutable='./bin/*'\neffect='execute'\nsubcommands=['z','a','z']\nnetwork=true\noptions={allow=['--color=*','-v'],deny=['--force']}\n[[rule]]\nname='a'\nexecutable='./bin/other'\neffect='execute'\n[[rule]]\nname='z'\nexecutable='./bin/*'\neffect='execute'\nsubcommands=['z','a','z']\nnetwork=true\noptions={allow=['--color=*','-v'],deny=['--force']}\n[[rule]]\nname='b'\nexecutable='./bin/b'\neffect='execute'\n[[deny]]\nname='z'\nexecutable='/absent/tool'\nany_arg=['--force','*']\n[[deny]]\nname='a'\nexecutable='/other/tool'",
    );
    let encoded = repository(&input, &Redactor::new()).unwrap();
    assert_eq!(
        source(SourceKind::Repository, &encoded.replace("version = 1", "")).rules,
        input.rules
    );
    assert!(!encoded.contains("inactive"));
    assert!(!encoded.contains("active ="));
    let restriction = Restrictions {
        deny: vec![deny("z"), deny("a"), deny("z"), deny("b")],
        protected_paths: vec!["z".into(), "a".into(), "z".into(), "b".into()],
        max_mode: PermissionMode::Ask,
    };
    let encoded = baseline(&restriction, &Redactor::new()).unwrap();
    let decoded = source(SourceKind::Baseline, &encoded.replace("version = 1", ""));
    assert_eq!(Restrictions::from_source(Some(&decoded)), restriction);
}

#[test]
fn loss_uses_membership_and_acknowledgements_bind_the_complete_target() {
    let old = Restrictions {
        deny: vec![deny("a"), deny("b"), deny("c"), deny("d"), deny("a")],
        protected_paths: vec!["x".into(), "y".into(), "z".into(), "w".into(), "x".into()],
        max_mode: PermissionMode::ReadOnly,
    };
    let target = Restrictions {
        deny: vec![deny("b"), deny("d")],
        protected_paths: vec!["y".into(), "w".into()],
        max_mode: PermissionMode::Ask,
    };
    let loss = Relaxation::between(&old, &target);
    assert_eq!(loss.deny, vec![deny("a"), deny("c")]);
    assert_eq!(loss.protected_paths, ["x", "z"]);
    assert_eq!(loss.max_mode, Some(PermissionMode::ReadOnly));
    let ack = Acknowledgement::new(loss.clone(), target.clone());
    assert!(ack.matches(&loss, &target));
    let mut changed = target.clone();
    changed.protected_paths.push("new".into());
    assert!(!ack.matches(&loss, &changed));
    let mut changed = target.clone();
    changed.deny.reverse();
    assert!(!ack.matches(&loss, &changed));
    let mut changed = target.clone();
    changed.protected_paths.reverse();
    assert!(!ack.matches(&loss, &changed));
    let mut reordered = old.clone();
    reordered.deny.rotate_left(1);
    reordered.protected_paths.rotate_left(1);
    let reordered_loss = Relaxation::between(&reordered, &target);
    assert_ne!(loss.deny, reordered_loss.deny);
    assert_ne!(loss.protected_paths, reordered_loss.protected_paths);
    assert!(ack.matches(&reordered_loss, &target));
    assert!(
        Relaxation::between(
            &old,
            &Restrictions {
                deny: vec![deny("a"), deny("b"), deny("c"), deny("d")],
                protected_paths: vec!["x".into(), "y".into(), "z".into(), "w".into()],
                max_mode: PermissionMode::ReadOnly
            }
        )
        .is_empty()
    );
}

#[test]
fn reparse_refuses_lost_fields_and_screens_before_comparing() {
    let expected = source(
        SourceKind::Repository,
        "protected_paths=['kept']\nsecret_exclusions=['private/**']",
    );
    assert!(matches!(
        round_trip(
            b"version=1\n",
            Expected::Repository(&expected),
            &Redactor::new()
        ),
        Err(DocumentError::Mismatch)
    ));
    let mut redactor = Redactor::new();
    redactor
        .add_known_value("round-trip-known-credential")
        .unwrap();
    let text = b"version=1\nprotected_paths=['round-trip-known-credential']";
    let error = round_trip(text, Expected::Repository(&expected), &redactor).unwrap_err();
    assert!(matches!(
        error,
        DocumentError::Load(LoadError::Credentials(_))
    ));
    assert!(!error.to_string().contains("round-trip-known-credential"));
}

#[cfg(unix)]
#[test]
fn serialization_reuses_classification_even_when_the_program_changes() {
    use crate::fixture::Scratch;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let root = Scratch::created("source-document-native-reuse");
    let program = fs::canonicalize(&root).unwrap().join("program");
    fs::write(&program, "not read").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let text = format!(
        "version=1\n[[rule]]\nname='program'\nexecutable={:?}\neffect='read'",
        program.to_str().unwrap()
    );
    let redactor = Redactor::new();
    let input = SourceEnvelope::parse(SourceKind::Repository, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |selector, field| {
            literal::classify(selector, field, None)
        })
        .unwrap();
    fs::remove_file(&program).unwrap();
    fs::create_dir(&program).unwrap();
    assert!(repository(&input, &redactor).is_ok());
}

#[test]
fn each_repository_field_and_baseline_field_is_compared_independently() {
    let redactor = Redactor::new();
    let input = source(
        SourceKind::Repository,
        "protected_paths=['z','a']\nsecret_exclusions=['cache/**']\n[[rule]]\nname='z'\nexecutable='./z'\neffect='execute'\nsubcommands=['z','a']\n[[rule]]\nname='a'\nexecutable='./a'\neffect='execute'\n[[deny]]\nname='z'\nexecutable='./z'\n[[deny]]\nname='a'\nexecutable='./a'",
    );
    let encoded = repository(&input, &redactor).unwrap();
    for field in 0..5 {
        let mut changed = source(SourceKind::Repository, &encoded.replace("version = 1", ""));
        match field {
            0 => changed.rules.reverse(),
            1 => {
                changed.rules[0]
                    .0
                    .insert("subcommands".into(), json!(["a", "z"]));
            }
            2 => changed.deny.reverse(),
            3 => changed.protected_paths.reverse(),
            4 => {
                changed.secret_exclusions = Some(
                    oclank_core::permissions::SecretExclusions::from_source(
                        ["other/**"],
                        &redactor,
                    )
                    .unwrap(),
                );
            }
            _ => unreachable!(),
        }
        assert!(matches!(
            round_trip(
                encoded.as_bytes(),
                Expected::Repository(&changed),
                &redactor
            ),
            Err(DocumentError::Mismatch)
        ));
    }
    let target = Restrictions {
        deny: input.deny,
        protected_paths: input.protected_paths,
        max_mode: PermissionMode::Ask,
    };
    let encoded = baseline(&target, &redactor).unwrap();
    for field in 0..3 {
        let mut changed = target.clone();
        match field {
            0 => changed.deny.reverse(),
            1 => changed.protected_paths.reverse(),
            2 => changed.max_mode = PermissionMode::FullAuto,
            _ => unreachable!(),
        }
        assert!(matches!(
            round_trip(encoded.as_bytes(), Expected::Baseline(&changed), &redactor),
            Err(DocumentError::Mismatch)
        ));
    }
}
