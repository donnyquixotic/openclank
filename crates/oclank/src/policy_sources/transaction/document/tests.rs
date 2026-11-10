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
        "protected_paths=['private/**','private/**']\nsecret_exclusions=['cache/**']\n[[rule]]\nname='same'\nexecutable='./bin/*'\neffect='execute'\n[[rule]]\nname='same'\nexecutable='./bin/*'\neffect='execute'\n[[deny]]\nname='deny'\nexecutable='/absent/tool'",
    );
    let encoded = repository(&input, &Redactor::new()).unwrap();
    assert_eq!(
        source(SourceKind::Repository, &encoded.replace("version = 1", "")).rules,
        input.rules
    );
    assert!(!encoded.contains("inactive"));
    assert!(!encoded.contains("active ="));
    let restriction = Restrictions {
        deny: vec![deny("a"), deny("a")],
        protected_paths: vec!["x".into(), "x".into()],
        max_mode: PermissionMode::Ask,
    };
    let encoded = baseline(&restriction, &Redactor::new()).unwrap();
    let decoded = source(SourceKind::Baseline, &encoded.replace("version = 1", ""));
    assert_eq!(Restrictions::from_source(Some(&decoded)), restriction);
}

#[test]
fn loss_uses_membership_and_acknowledgements_bind_the_complete_target() {
    let old = Restrictions {
        deny: vec![deny("a"), deny("b"), deny("a")],
        protected_paths: vec!["x".into(), "y".into(), "x".into()],
        max_mode: PermissionMode::ReadOnly,
    };
    let target = Restrictions {
        deny: vec![deny("b")],
        protected_paths: vec!["y".into()],
        max_mode: PermissionMode::Ask,
    };
    let loss = Relaxation::between(&old, &target);
    assert_eq!(loss.deny, vec![deny("a")]);
    assert_eq!(loss.protected_paths, ["x"]);
    assert_eq!(loss.max_mode, Some(PermissionMode::ReadOnly));
    let ack = Acknowledgement::new(loss.clone(), target.clone());
    assert!(ack.matches(&loss, &target));
    let mut changed = target.clone();
    changed.protected_paths.push("new".into());
    assert!(!ack.matches(&loss, &changed));
    let mut reordered = old.clone();
    reordered.deny.reverse();
    reordered.protected_paths.reverse();
    assert!(ack.matches(&Relaxation::between(&reordered, &target), &target));
    assert!(
        Relaxation::between(
            &old,
            &Restrictions {
                deny: vec![deny("a"), deny("b")],
                protected_paths: vec!["x".into(), "y".into()],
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
            SourceKind::Repository,
            b"version=1\n",
            &expected,
            &Redactor::new()
        ),
        Err(DocumentError::Mismatch)
    ));
    let mut redactor = Redactor::new();
    redactor
        .add_known_value("round-trip-known-credential")
        .unwrap();
    let text = b"version=1\nprotected_paths=['round-trip-known-credential']";
    let error = round_trip(SourceKind::Repository, text, &expected, &redactor).unwrap_err();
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
