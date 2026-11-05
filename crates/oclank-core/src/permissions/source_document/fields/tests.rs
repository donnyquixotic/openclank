use super::*;
use crate::permissions::{RuleSchemaProblem, SourceEnvelope};
use std::error::Error;

fn decode(kind: SourceKind, text: &str) -> Result<DecodedSource, SourceFieldsError> {
    SourceEnvelope::parse(kind, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
}

#[test]
fn source_fields_user_documents_preserve_order_duplicates_and_unresolved_text() {
    for kind in [SourceKind::Global, SourceKind::Repository] {
        let source = decode(kind, "version=1\nrule=[{name='same',executable='unresolved first',effect='read'},{name='same',executable='unresolved second',effect='write'}]\ndeny=[{name='deny',executable='unresolved deny'},{name='deny',executable='unresolved deny'}]\nprotected_paths=['Exact/Path','Exact/Path']\nsecret_exclusions=['Extra/**','extra/**']").unwrap();
        assert_eq!(source.kind(), kind);
        let SourceFields::User(fields) = source.fields() else {
            panic!("expected user fields");
        };
        assert_eq!(fields.rules.len(), 2);
        assert_eq!(fields.deny.len(), 2);
        assert_eq!(fields.rules[0].fields()["executable"], "unresolved first");
        assert_eq!(fields.rules[1].fields()["executable"], "unresolved second");
        assert_eq!(fields.rules[0].fields()["positionals"]["max"], 0);
        assert_eq!(fields.rules[1].fields()["network"], false);
        assert_eq!(fields.protected_paths, ["Exact/Path", "Exact/Path"]);
        assert_eq!(fields.secret_exclusions, ["Extra/**", "extra/**"]);
    }
}

#[test]
fn source_fields_empty_inputs_materialize_only_their_source_family_defaults() {
    for kind in [SourceKind::Global, SourceKind::Repository] {
        let source = decode(kind, "version=1").unwrap();
        let SourceFields::User(fields) = source.fields() else {
            panic!("expected user fields");
        };
        assert_eq!(fields.rules.len(), 0);
        assert_eq!(fields.deny.len(), 0);
        assert_eq!(fields.protected_paths, Vec::<String>::new());
        assert_eq!(fields.secret_exclusions, Vec::<String>::new());
    }
    for kind in [SourceKind::Baseline, SourceKind::Project] {
        for (text, mode) in [
            ("version=1", PermissionMode::FullAuto),
            ("version=1\nmax_mode='read-only'", PermissionMode::ReadOnly),
            ("version=1\nmax_mode='ask'", PermissionMode::Ask),
            ("version=1\nmax_mode='auto-edit'", PermissionMode::AutoEdit),
            ("version=1\nmax_mode='full-auto'", PermissionMode::FullAuto),
        ] {
            let source = decode(kind, text).unwrap();
            let SourceFields::Restrictions(fields) = source.fields() else {
                panic!("expected restrictions");
            };
            assert_eq!(fields.max_mode, mode);
            assert_eq!(fields.deny.len(), 0);
        }
    }
    let project = decode(
        SourceKind::Project,
        "rule=17\nsecret_exclusions=false\nunknown=1979-05-27",
    )
    .unwrap();
    assert_eq!(
        project.ignored_project_keys(),
        ["rule", "secret_exclusions", "unknown"]
    );
    assert!(matches!(project.fields(), SourceFields::Restrictions(_)));
}

#[test]
fn source_fields_reject_wrong_recognized_types_instead_of_ignoring_or_defaulting_them() {
    for (kind, keys) in [
        (
            SourceKind::Global,
            ["rule", "deny", "protected_paths", "secret_exclusions"].as_slice(),
        ),
        (
            SourceKind::Repository,
            ["rule", "deny", "protected_paths", "secret_exclusions"].as_slice(),
        ),
        (
            SourceKind::Baseline,
            ["deny", "protected_paths", "max_mode"].as_slice(),
        ),
        (
            SourceKind::Project,
            ["deny", "protected_paths", "max_mode"].as_slice(),
        ),
    ] {
        for key in keys {
            let error = decode(kind, &format!("version=1\n{key}=false"))
                .err()
                .unwrap();
            assert_eq!(error.kind, kind);
            assert_eq!(error.problem, SourceFieldsProblem::Type);
        }
    }
    for value in ["'ASK'", "'full-auto '", "''", "'unsupported'"] {
        let error = decode(SourceKind::Project, &format!("max_mode={value}"))
            .err()
            .unwrap();
        assert_eq!(error.field, SourceField::MaxMode);
        assert_eq!(error.problem, SourceFieldsProblem::Range);
    }
}

#[test]
fn source_fields_preserve_original_root_and_nested_rule_failure_indices_without_text() {
    for (key, field, good) in [
        (
            "rule",
            SourceField::Rule,
            "{name='ok',executable='missing',effect='read'}",
        ),
        (
            "deny",
            SourceField::Deny,
            "{name='ok',executable='missing'}",
        ),
    ] {
        let error = decode(
            SourceKind::Repository,
            &format!("version=1\n{key}=[{good},17]"),
        )
        .err()
        .unwrap();
        assert_eq!(error.field, field);
        assert_eq!(error.index, Some(1));
        assert_eq!(error.problem, SourceFieldsProblem::Type);
        let error = decode(SourceKind::Repository, &format!("version=1\n{key}=[{good},{{name='private-value',executable='private-path',private-key=1979-05-27}}]")).err().unwrap();
        assert_eq!(error.index, Some(1));
        assert_eq!(error.rule.unwrap().problem, RuleSchemaProblem::UnknownField);
        assert!(error.source().is_some());
        assert!(!format!("{error:?} {error}").contains("private-"));
    }
}

#[test]
fn source_fields_never_coerce_toml_dates_floats_or_deeply_invalid_values_into_rule_text() {
    for bad in [
        "executable=1979-05-27",
        "timeout_s=1.0",
        "timeout_s=nan",
        "timeout_s=inf",
        "options={allow=[[[['bad']]]]}",
        "options={allow=[1979-05-27]}",
    ] {
        let executable = if bad.starts_with("executable") {
            ""
        } else {
            ",executable='missing'"
        };
        let error = decode(
            SourceKind::Global,
            &format!("version=1\nrule=[{{name='read',effect='read'{executable},{bad}}}]"),
        )
        .err()
        .unwrap();
        assert_eq!(error.field, SourceField::Rule);
        assert_eq!(error.rule.unwrap().problem, RuleSchemaProblem::Type);
    }
    let error = decode(SourceKind::Global, "version=1\nrule=[{name='read',executable='missing',effect='read',options={private-key=1979-05-27}}]").err().unwrap();
    assert_eq!(error.rule.unwrap().problem, RuleSchemaProblem::UnknownField);
}

#[test]
fn source_fields_accept_full_depth_options_and_environment_without_reordering() {
    let source = decode(SourceKind::Global, "version=1\nrule=[{name='read',executable='missing',effect='read',options={allow=['--z','--a','--z'],deny=['--b','--a']},env={pass=['Z','A','Z']}}]").unwrap();
    let SourceFields::User(fields) = source.fields() else {
        panic!("expected user source");
    };
    assert_eq!(
        fields.rules[0].fields()["options"]["allow"],
        serde_json::json!(["--z", "--a", "--z"])
    );
    assert_eq!(
        fields.rules[0].fields()["options"]["deny"],
        serde_json::json!(["--b", "--a"])
    );
    assert_eq!(
        fields.rules[0].fields()["env"]["pass"],
        serde_json::json!(["Z", "A", "Z"])
    );
}

#[test]
fn source_fields_validate_decoded_path_and_exclusion_text_without_normalizing_or_deduplicating() {
    for key in ["protected_paths", "secret_exclusions"] {
        for bad in ["''", "'private-value'", "'é'"] {
            let value = if bad == "'private-value'" {
                format!("'{}'", "é".repeat(2049))
            } else if bad == "'é'" {
                "\"\\u0085\"".to_owned()
            } else {
                bad.to_owned()
            };
            let error = decode(
                SourceKind::Global,
                &format!("version=1\n{key}=['ok',{value}]"),
            )
            .err()
            .unwrap();
            assert_eq!(error.index, Some(1));
            assert_eq!(error.problem, SourceFieldsProblem::Text);
        }
        assert!(
            decode(
                SourceKind::Global,
                &format!("version=1\n{key}=['{}']", "é".repeat(2048))
            )
            .is_ok()
        );
        let error = decode(
            SourceKind::Global,
            &format!("version=1\n{key}=['ok',1979-05-27]"),
        )
        .err()
        .unwrap();
        assert_eq!(error.index, Some(1));
        assert_eq!(error.problem, SourceFieldsProblem::Type);
    }
}
