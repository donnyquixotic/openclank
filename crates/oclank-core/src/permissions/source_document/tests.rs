use super::*;
use std::error::Error;

#[test]
fn source_envelopes_guard_tree_construction_and_cleanup_in_a_subprocess() {
    const CHILD: &str = "OPENCLANK_SOURCE_NESTING_FIXTURE_CHILD";
    if let Some(mode) = std::env::var_os(CHILD) {
        if mode == "hang" {
            std::thread::sleep(std::time::Duration::from_secs(60));
            return;
        }
        for text in deep_sources() {
            let called = std::cell::Cell::new(false);
            assert!(
                syntax::parse_after_nesting(&text, || {
                    called.set(true);
                    Ok(())
                })
                .is_err()
            );
            assert!(!called.get());
            for kind in KINDS {
                let error = rejected(kind, text.as_bytes());
                assert_eq!(error.kind, kind);
                assert!(matches!(
                    error.problem,
                    SourceEnvelopeProblem::Syntax { .. }
                ));
                assert!(!format!("{error:?} {error}").contains("private-deep-canary"));
                assert!(error.source().is_none());
            }
        }
        let boundary = format!("version=1\ndeny={}0{}", "{a=".repeat(79), "}".repeat(79));
        let called = std::cell::Cell::new(false);
        syntax::parse_after_nesting(&boundary, || {
            called.set(true);
            Ok(())
        })
        .unwrap();
        assert!(called.get());
        for kind in KINDS {
            assert!(SourceEnvelope::parse(kind, Some(boundary.as_bytes())).is_ok());
        }
        return;
    }
    let output = crate::permissions::test_process::output_before(
        std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "permissions::source_document::tests::source_envelopes_guard_tree_construction_and_cleanup_in_a_subprocess", "--nocapture"])
        .env(CHILD, "1"),
        std::time::Duration::from_secs(10),
    ).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    let expired = crate::permissions::test_process::output_before(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "permissions::source_document::tests::source_envelopes_guard_tree_construction_and_cleanup_in_a_subprocess"])
            .env(CHILD, "hang"),
        std::time::Duration::from_millis(100),
    ).unwrap_err();
    assert_eq!(expired.kind(), std::io::ErrorKind::TimedOut);
}

fn deep_sources() -> Vec<String> {
    let body = format!(
        "{}0{}",
        format!("{{{}a=", "a.".repeat(79)).repeat(80),
        "}".repeat(80)
    );
    let mut sources = Vec::new();
    for key in ["deny", "private-deep-canary"] {
        let text = format!("version=1\n{key}={body}");
        for suffix in ["", "\nmalformed=[", "\nversion=1", "}"] {
            sources.push(text.clone() + suffix);
        }
        sources.push(text[..text.len() - 1].to_owned());
    }
    let inherited = format!(
        "[[a.b]]\n[[a.b.c]]\n[[a.b.c.d]]\n[a]\nb.c.d.e.f={}0{}",
        "{x=".repeat(72),
        "}".repeat(72)
    );
    for suffix in ["", "\n[[a.b]]", "\nmalformed=["] {
        sources.push(inherited.clone() + suffix);
    }
    sources
}

const KINDS: [SourceKind; 4] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
    SourceKind::Project,
];

fn rejected(kind: SourceKind, text: &[u8]) -> SourceEnvelopeError {
    SourceEnvelope::parse(kind, Some(text)).err().unwrap()
}

#[test]
fn source_envelopes_distinguish_missing_empty_and_explicit_empty_versioned_documents() {
    for kind in KINDS {
        assert!(SourceEnvelope::parse(kind, None).unwrap().is_none());
        for text in [b"".as_slice(), b" # comment\n", b"version = 1\n"] {
            let result = SourceEnvelope::parse(kind, Some(text));
            if kind == SourceKind::Project || text.starts_with(b"version") {
                let envelope = result.unwrap().unwrap();
                assert_eq!(envelope.kind(), kind);
                assert_eq!(envelope.ignored_project_keys(), Vec::<String>::new());
            } else {
                assert_eq!(
                    result.err().unwrap().problem,
                    SourceEnvelopeProblem::Version
                );
            }
        }
    }
}

#[test]
fn source_envelopes_require_exact_integer_version_without_coercion() {
    for kind in KINDS {
        for value in [
            "\"1\"",
            "1.0",
            "true",
            "false",
            "0",
            "2",
            "[]",
            "{}",
            "1979-05-27",
        ] {
            let error = rejected(kind, format!("version = {value}\n").as_bytes());
            assert_eq!(error.kind, kind);
            assert_eq!(error.problem, SourceEnvelopeProblem::Version, "{value}");
        }
        for value in ["1", "+1", "0x1", "0o1", "0b1"] {
            assert!(
                SourceEnvelope::parse(kind, Some(format!("version={value}").as_bytes())).is_ok()
            );
        }
    }
}

#[test]
fn source_envelopes_reject_unknown_trusted_keys_and_reserve_unimplemented_user_settings() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
    ] {
        let error = rejected(kind, b"version=1\n\"private-key\"='private-value'\n");
        assert_eq!(error.problem, SourceEnvelopeProblem::UnknownField);
        assert!(!format!("{error:?} {error}").contains("private-"));
        assert!(error.source().is_none());
        for key in ["git", "user_shell"] {
            let error = rejected(kind, format!("version=1\n[{key}]\n").as_bytes());
            assert_eq!(
                error.problem,
                if kind == SourceKind::Baseline {
                    SourceEnvelopeProblem::UnknownField
                } else {
                    SourceEnvelopeProblem::UnsupportedSetting
                }
            );
        }
    }
    for (kind, key) in [
        (SourceKind::Global, "max_mode"),
        (SourceKind::Repository, "max_mode"),
        (SourceKind::Baseline, "rule"),
        (SourceKind::Baseline, "secret_exclusions"),
    ] {
        assert_eq!(
            rejected(kind, format!("version=1\n{key}=[]\n").as_bytes()).problem,
            SourceEnvelopeProblem::UnknownField
        );
    }
}

#[test]
fn source_envelopes_project_extraction_discards_complete_ignored_values_but_retains_known_fields() {
    let text = b"rule=17\nsecret_exclusions=['private-value']\nunknown={nested={value=1979-05-27}}\ndeny=[]\nprotected_paths=['Exact/Path']\nmax_mode='ask'\n[git]\nsetting='private-value'\n";
    let envelope = SourceEnvelope::parse(SourceKind::Project, Some(text))
        .unwrap()
        .unwrap();
    assert_eq!(
        envelope.ignored_project_keys(),
        ["git", "rule", "secret_exclusions", "unknown"]
    );
    assert!(envelope.get(SourceField::Rule).is_none());
    assert!(envelope.get(SourceField::SecretExclusions).is_none());
    assert_eq!(
        envelope.get(SourceField::Deny),
        Some(&Value::Array(Vec::new()))
    );
    assert_eq!(
        envelope.get(SourceField::MaxMode).and_then(Value::as_str),
        Some("ask")
    );
    assert_eq!(
        envelope
            .get(SourceField::ProtectedPaths)
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_str(),
        Some("Exact/Path")
    );
    assert!(envelope.get(SourceField::Version).is_none());
    assert!(matches!(
        rejected(SourceKind::Project, b"ignored='unterminated").problem,
        SourceEnvelopeProblem::Syntax { .. }
    ));
}

#[test]
fn source_envelopes_validate_all_syntax_and_encoding_without_parser_snippet_or_value_leakage() {
    for text in [
        b"version=1\nprivate-key='private-value\n".as_slice(),
        b"version=1\nversion=2\n# private-value\n",
        b"version=1\n[private-key\n",
    ] {
        for kind in KINDS {
            let error = rejected(kind, text);
            assert!(
                matches!(error.problem, SourceEnvelopeProblem::Syntax { offset: Some(offset) } if offset <= text.len())
            );
            assert!(!format!("{error:?} {error}").contains("private-"));
            assert!(error.source().is_none());
        }
    }
    for kind in KINDS {
        assert_eq!(
            rejected(kind, &[0xff]).problem,
            SourceEnvelopeProblem::Encoding
        );
        assert_eq!(
            rejected(kind, &vec![0xff; MAX_POLICY_SOURCE_BYTES + 1]).problem,
            SourceEnvelopeProblem::TooLarge
        );
    }
}

#[test]
fn source_envelopes_enforce_raw_bound_including_comments_and_ignored_project_values() {
    let mut bytes = b"version=1\n#".to_vec();
    bytes.resize(MAX_POLICY_SOURCE_BYTES, b'x');
    for kind in KINDS {
        assert!(SourceEnvelope::parse(kind, Some(&bytes)).is_ok());
        let mut oversized = bytes.clone();
        oversized.push(b'x');
        assert_eq!(
            rejected(kind, &oversized).problem,
            SourceEnvelopeProblem::TooLarge
        );
    }
    let mut bytes = b"ignored='".to_vec();
    bytes.resize(MAX_POLICY_SOURCE_BYTES, b'x');
    bytes.push(b'\'');
    assert_eq!(
        rejected(SourceKind::Project, &bytes).problem,
        SourceEnvelopeProblem::TooLarge
    );
}

#[test]
fn source_envelopes_preserve_valid_tables_with_internal_datetime_marker_keys() {
    let marker = "$__toml_private_datetime";
    for value in ["0", "'1979-05-27'", "{nested=[1,2,3]}"] {
        let project = SourceEnvelope::parse(
            SourceKind::Project,
            Some(format!("ignored={{'{marker}'={value}}}").as_bytes()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(project.ignored_project_keys(), ["ignored"]);
        let source = SourceEnvelope::parse(SourceKind::Global, Some(format!("version=1\nrule=[{{'{marker}'={value}}}]\ndeny={{nested={{'{marker}'={value}}}}}").as_bytes())).unwrap().unwrap();
        let rules = source.get(SourceField::Rule).unwrap().as_array().unwrap();
        assert!(rules[0].is_table());
        assert_eq!(rules[0].as_table().unwrap().len(), 1);
        assert!(rules[0].get(marker).is_some());
        assert!(
            source
                .get(SourceField::Deny)
                .unwrap()
                .get("nested")
                .unwrap()
                .is_table()
        );
    }
    let source = SourceEnvelope::parse(
        SourceKind::Global,
        Some(b"version=1\ndeny=[1979-05-27,{value=1979-05-27}]"),
    )
    .unwrap()
    .unwrap();
    let values = source.get(SourceField::Deny).unwrap().as_array().unwrap();
    assert!(values[0].is_datetime());
    assert!(values[1].get("value").unwrap().is_datetime());
}

#[test]
fn source_envelopes_preserve_numeric_boundaries_and_refuse_retained_overflow_safely() {
    let source = SourceEnvelope::parse(SourceKind::Global, Some(b"version=1\ndeny=[-9_223_372_036_854_775_808,9_223_372_036_854_775_807,0b1010_1010,0o7_7,0x7_f,1_0.5]")).unwrap().unwrap();
    let values = source.get(SourceField::Deny).unwrap().as_array().unwrap();
    for (index, expected) in [i64::MIN, i64::MAX, 170, 63, 127].into_iter().enumerate() {
        assert_eq!(values[index].as_integer(), Some(expected));
    }
    assert_eq!(values[5].as_float(), Some(10.5));
    for value in ["inf", "+inf", "-inf", "nan", "+nan", "-nan"] {
        let source = SourceEnvelope::parse(
            SourceKind::Global,
            Some(format!("version=1\ndeny=[{value}]").as_bytes()),
        )
        .unwrap()
        .unwrap();
        let number = source.get(SourceField::Deny).unwrap().as_array().unwrap()[0]
            .as_float()
            .unwrap();
        assert_eq!(number.is_nan(), value.ends_with("nan"));
        assert_eq!(number.is_infinite(), value.ends_with("inf"));
        assert_eq!(number.is_sign_negative(), value.starts_with('-'));
    }
    for value in [
        "9223372036854775808",
        "-9223372036854775809",
        "0x8000000000000000",
        "1e999",
        "-1e999",
    ] {
        let text = format!("version=1\ndeny=[{value}]");
        let error = rejected(SourceKind::Global, text.as_bytes());
        assert!(
            matches!(error.problem, SourceEnvelopeProblem::Syntax { offset: Some(offset) } if offset <= text.len())
        );
        assert!(error.source().is_none());
        assert!(!format!("{error:?} {error}").contains(value));
    }
}
