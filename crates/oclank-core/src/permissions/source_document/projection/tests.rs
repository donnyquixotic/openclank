use std::cell::Cell;
use std::io;

use super::*;
use crate::permissions::SourceEnvelope;

fn source(kind: SourceKind, text: &str) -> ScreenedSource {
    SourceEnvelope::parse(kind, Some(format!("version=1\n{text}").as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&Redactor::new())
        .unwrap()
}

#[test]
fn projection_keeps_complete_ordered_rules_and_inactive_positions() {
    let calls = Cell::new(0);
    let projected = source(SourceKind::Repository, "[[rule]]\nname='same'\nexecutable='/alias/tool'\neffect='read'\n[[rule]]\nname='same'\nexecutable='/missing/tool'\neffect='execute'\n[[rule]]\nname='worktree'\nexecutable='./bin/*'\neffect='execute'\n[[deny]]\nname='same'\nexecutable='/alias/tool'\nany_arg=['x','x']")
        .project_literals(&Redactor::new(), |selector, _| {
            calls.set(calls.get()+1);
            Ok::<_, io::Error>(if selector.as_str()=="/missing/tool" { LiteralProjection::Absent } else { LiteralProjection::Present("/canonical/tool".to_owned()) })
        }).unwrap();
    assert_eq!(calls.get(), 3);
    assert_eq!(projected.rules.len(), 3);
    assert_eq!(projected.rules[0].0["executable"], "/canonical/tool");
    assert_eq!(
        projected.rules[0].0["options"],
        serde_json::json!({"allow":[],"deny":[]})
    );
    assert!(!projected.rules[0].0.contains_key("network"));
    assert_eq!(projected.rules[1].0["executable"], "/missing/tool");
    assert_eq!(projected.rules[1].0["network"], false);
    assert_eq!(projected.rules[2].0["executable"], "./bin/*");
    assert_eq!(
        projected.inactive,
        vec![RuleLocation {
            field: SourceField::Rule,
            index: 1
        }]
    );
    assert_eq!(
        projected.deny[0].0["any_arg"],
        serde_json::json!(["x", "x"])
    );
    assert!(!projected.rules[1].0.contains_key("active"));
}

#[test]
fn all_source_denies_are_classified_and_late_failure_refuses_whole() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        let calls = Cell::new(0);
        let result=source(kind,"[[deny]]\nname='first'\nexecutable='/first'\n[[deny]]\nname='second'\nexecutable='/second'")
            .project_literals(&Redactor::new(),|_,field| {
                assert_eq!(field,SourceField::Deny);calls.set(calls.get()+1);
                if calls.get()==1 {Ok(LiteralProjection::Absent)} else {Err(io::Error::from(io::ErrorKind::PermissionDenied))}
            });
        assert_eq!(calls.get(), 2);
        assert!(
            matches!(result,Err(SourceProjectionError::Literal {kind:got,location:RuleLocation {field:SourceField::Deny,index:1},..}) if got==kind)
        );
    }
}

#[test]
fn whole_grammar_and_protection_are_checked_before_native_queries() {
    for text in [
        "[[deny]]\nname='valid'\nexecutable='/first'\n[[deny]]\nname='invalid'\nexecutable='bare'",
        "protected_paths=['a/**b']\n[[deny]]\nname='valid'\nexecutable='/first'",
    ] {
        let result = source(SourceKind::Global, text).project_literals(
            &Redactor::new(),
            |_, _| -> Result<LiteralProjection, io::Error> {
                panic!("native query before complete grammar validation")
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn canonical_projection_is_screened_and_cannot_change_selector_form() {
    let mut redactor = Redactor::new();
    redactor
        .add_known_value("fixture-canonical-secret")
        .unwrap();
    for canonical in [
        "./bin/*",
        "/bin/*",
        "/bad/../name",
        "/tool/fixture-canonical-secret",
    ] {
        let result = source(
            SourceKind::Global,
            "[[deny]]\nname='label'\nexecutable='/supplied'",
        )
        .project_literals(&redactor, |_, _| {
            Ok::<_, io::Error>(LiteralProjection::Present(canonical.to_owned()))
        });
        let error = result.err().unwrap();
        assert!(!error.to_string().contains("fixture-canonical-secret"));
        if canonical.ends_with("fixture-canonical-secret") {
            assert!(matches!(error, SourceProjectionError::Credential { .. }));
        } else {
            assert!(matches!(
                error,
                SourceProjectionError::InvalidProjection { .. }
            ));
        }
    }
}
