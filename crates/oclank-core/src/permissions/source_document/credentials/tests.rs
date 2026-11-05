use super::*;
use crate::permissions::{SecretPattern, SourceEnvelope};
use std::error::Error;

const CANARY: &str = "source-canary-value";

fn source(kind: SourceKind, body: &str) -> DecodedSource {
    SourceEnvelope::parse(kind, Some(format!("version=1\n{body}").as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
}

fn redactor(value: &str) -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_known_value(value).unwrap();
    redactor
}

#[test]
fn source_credential_screening_checks_every_supplied_rule_string_including_nested_constraints() {
    let mut redactor = redactor(CANARY);
    redactor.add_known_value("SOURCE_CANARY_VALUE").unwrap();
    for table in [
        "name='source-canary-value',executable='missing',effect='read'",
        "name='ok',executable='source-canary-value',effect='read'",
        "name='ok',executable='missing',effect='read',subcommands=['ok','source-canary-value']",
        "name='ok',executable='missing',effect='read',options={allow=['source-canary-value']}",
        "name='ok',executable='missing',effect='read',options={deny=['source-canary-value']}",
        "name='ok',executable='missing',effect='execute',cache_roots=['source-canary-value']",
        "name='ok',executable='missing',effect='read',env={pass=['SOURCE_CANARY_VALUE']}",
    ] {
        let error = source(
            SourceKind::Repository,
            &format!("rule=[{{name='first',executable='missing',effect='read'}},{{{table}}}]"),
        )
        .screen_credentials(&redactor)
        .err()
        .unwrap();
        assert_eq!(
            error,
            SourceScreenError::Credential {
                kind: SourceKind::Repository,
                field: SourceField::Rule,
                index: 1
            }
        );
        assert!(!format!("{error:?} {error}").contains(CANARY));
        assert!(error.source().is_none());
    }
}

#[test]
fn source_credential_screening_checks_denies_and_protected_paths_in_every_source_family() {
    let redactor = redactor(CANARY);
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        for (body, field, index) in [
            (
                "deny=[{name='source-canary-value',executable='missing'}]",
                SourceField::Deny,
                0,
            ),
            (
                "deny=[{name='deny',executable='missing',any_arg=['source-canary-value']}]",
                SourceField::Deny,
                0,
            ),
            (
                "protected_paths=['safe','source-canary-value']",
                SourceField::ProtectedPaths,
                1,
            ),
        ] {
            let error = source(kind, body)
                .screen_credentials(&redactor)
                .err()
                .unwrap();
            assert_eq!(error, SourceScreenError::Credential { kind, field, index });
        }
    }
}

#[test]
fn source_credential_screening_uses_supplied_and_normalized_exclusions_before_deduplication() {
    for (known, body, index) in [
        (
            "SOURCE-CANARY-VALUE",
            "secret_exclusions=['source-canary-value','SOURCE-CANARY-VALUE']",
            1,
        ),
        (CANARY, "secret_exclusions=['SOURCE-CANARY-VALUE']", 0),
    ] {
        let error = source(SourceKind::Global, body)
            .screen_credentials(&redactor(known))
            .err()
            .unwrap();
        assert_eq!(
            error,
            SourceScreenError::Exclusions {
                kind: SourceKind::Global,
                source: SecretExclusionSourceError::Credential { index }
            }
        );
        assert!(!format!("{error:?} {error}").contains("CANARY"));
        assert!(error.source().is_some());
    }
    let token = format!("{}{}", "sk-", "a".repeat(32));
    let error = source(
        SourceKind::Global,
        &format!("rule=[{{name='rule',executable='{token}',effect='read'}}]"),
    )
    .screen_credentials(&Redactor::new())
    .err()
    .unwrap();
    assert!(matches!(
        error,
        SourceScreenError::Credential {
            field: SourceField::Rule,
            ..
        }
    ));
}

#[test]
fn source_credential_screening_preserves_raw_data_and_canonicalizes_only_valid_user_exclusions() {
    let screened = source(SourceKind::Global, "rule=[{name='same',executable='missing',effect='read'},{name='same',executable='missing',effect='read'}]\nprotected_paths=['Exact/Path','Exact/Path']\nsecret_exclusions=['PRIVATE/**','private/**','*.PEM']").screen_credentials(&Redactor::new()).unwrap();
    let SourceFields::User(fields) = screened.decoded().fields() else {
        panic!("expected user source");
    };
    assert_eq!(fields.rules.len(), 2);
    assert_eq!(fields.protected_paths, ["Exact/Path", "Exact/Path"]);
    assert_eq!(
        fields.secret_exclusions,
        ["PRIVATE/**", "private/**", "*.PEM"]
    );
    assert_eq!(
        screened
            .user_exclusions()
            .unwrap()
            .as_slice()
            .iter()
            .map(SecretPattern::as_str)
            .collect::<Vec<_>>(),
        ["*.pem", "private/**"]
    );
    let error = source(
        SourceKind::Repository,
        "secret_exclusions=['private/**','a/***']",
    )
    .screen_credentials(&Redactor::new())
    .err()
    .unwrap();
    assert!(matches!(
        error,
        SourceScreenError::Exclusions {
            source: SecretExclusionSourceError::Invalid { index: 1, .. },
            ..
        }
    ));
    assert!(!format!("{error:?} {error}").contains("a/***"));
}

#[test]
fn source_credential_screening_ignores_non_executable_project_values_and_keeps_warning_keys_untrusted()
 {
    let screened = source(SourceKind::Project, "rule='source-canary-value'\nsecret_exclusions=['source-canary-value']\nsource-canary-value='ignored value'").screen_credentials(&redactor(CANARY)).unwrap();
    assert_eq!(screened.decoded().kind(), SourceKind::Project);
    assert_eq!(
        screened.decoded().ignored_project_keys(),
        ["rule", "secret_exclusions", CANARY]
    );
    assert!(screened.user_exclusions().is_none());
    assert!(
        source(SourceKind::Baseline, "")
            .screen_credentials(&Redactor::new())
            .unwrap()
            .user_exclusions()
            .is_none()
    );
}
