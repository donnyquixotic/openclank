use super::*;
use std::error::Error;

fn allow() -> JsonObject {
    json!({"name":"read", "executable":"/usr/bin/pwd", "effect":"read"})
        .as_object()
        .unwrap()
        .clone()
}

fn reject(fields: JsonObject) -> RuleSchemaError {
    ParsedAllowRule::decode(fields).err().unwrap()
}

#[test]
fn current_rule_schema_materializes_complete_conservative_defaults_without_read_capabilities() {
    let rule = ParsedAllowRule::decode(allow()).unwrap();
    assert_eq!(rule.fields(), json!({"name":"read", "executable":"/usr/bin/pwd", "effect":"read", "subcommands":[], "options":{"allow":[],"deny":[]}, "positionals":{"max":0,"paths":"none"}, "env":{"pass":[]}, "timeout_s":300}).as_object().unwrap());
    for effect in ["write", "execute"] {
        let mut fields = allow();
        fields.insert("effect".into(), json!(effect));
        let rule = ParsedAllowRule::decode(fields).unwrap();
        assert_eq!(rule.fields()["network"], false);
        assert_eq!(rule.fields()["local_ipc"], false);
        assert_eq!(rule.fields()["cache_roots"], json!([]));
    }
}

#[test]
fn current_rule_schema_requires_explicit_exact_fields_and_rejects_unknown_nested_keys() {
    for key in ["name", "executable", "effect"] {
        let mut fields = allow();
        fields.remove(key);
        assert_eq!(reject(fields).problem, Problem::MissingField);
    }
    for key in [
        "name",
        "executable",
        "effect",
        "options",
        "positionals",
        "env",
    ] {
        for value in [json!(false), json!(0), json!(null), json!([])] {
            let mut fields = allow();
            fields.insert(key.into(), value);
            assert_eq!(reject(fields).problem, Problem::Type, "{key}");
        }
    }
    for parent in [None, Some("options"), Some("positionals"), Some("env")] {
        let mut fields = allow();
        if let Some(parent) = parent {
            fields.insert(
                parent.into(),
                json!({"private-unknown-key":"private-value"}),
            );
        } else {
            fields.insert("private-unknown-key".into(), json!("private-value"));
        }
        let error = reject(fields);
        assert_eq!(error.problem, Problem::UnknownField);
        assert!(!format!("{error:?} {error}").contains("private-"));
        assert!(error.source().is_none());
    }
}

#[test]
fn current_rule_schema_rejects_forbidden_read_keys_by_presence_and_requires_network_for_ipc() {
    for (key, value) in [
        ("network", json!(false)),
        ("local_ipc", json!(false)),
        ("cache_roots", json!([])),
    ] {
        let mut fields = allow();
        fields.insert(key.into(), value);
        assert_eq!(reject(fields).problem, Problem::ForbiddenField);
    }
    let mut fields = allow();
    fields.insert("effect".into(), json!("execute"));
    fields.insert("local_ipc".into(), json!(true));
    assert_eq!(reject(fields.clone()).problem, Problem::InvalidCombination);
    fields.insert("network".into(), json!(true));
    assert!(ParsedAllowRule::decode(fields).is_ok());
    for key in ["network", "local_ipc", "cache_roots"] {
        let mut fields = allow();
        fields.insert("effect".into(), json!("write"));
        fields.insert(key.into(), json!(null));
        assert_eq!(reject(fields).problem, Problem::Type);
    }
}

#[test]
fn current_rule_schema_preserves_literal_strings_duplicates_order_and_unresolved_selectors() {
    let mut fields = allow();
    fields.insert("name".into(), json!(" label "));
    fields.insert("executable".into(), json!("not resolved or split"));
    fields.insert("subcommands".into(), json!(["z", "*", "z", "two words"]));
    fields.insert(
        "options".into(),
        json!({"allow":["--z", "--a", "--z"], "deny":["--a"]}),
    );
    fields.insert(
        "positionals".into(),
        json!({"max": u32::MAX, "paths":"declared"}),
    );
    fields.insert("env".into(), json!({"pass":["Z", "a", "Z"]}));
    fields.insert("timeout_s".into(), json!(u32::MAX));
    let rule = ParsedAllowRule::decode(fields.clone()).unwrap();
    assert_eq!(rule.fields(), &fields);
}

#[test]
fn current_rule_schema_checks_decoded_byte_bounds_and_all_control_characters_without_trimming() {
    for (key, limit) in [("name", 256), ("executable", 4096)] {
        let mut fields = allow();
        fields.insert(key.into(), json!("é".repeat(limit / 2)));
        assert!(ParsedAllowRule::decode(fields.clone()).is_ok());
        fields.insert(key.into(), json!("é".repeat(limit / 2 + 1)));
        assert_eq!(reject(fields).problem, Problem::Text);
        for text in ["", "line\nvalue", "\0", "\u{7f}", "\u{85}", "\u{9f}"] {
            let mut fields = allow();
            fields.insert(key.into(), json!(text));
            assert_eq!(reject(fields).problem, Problem::Text);
        }
    }
    for key in ["subcommands", "options", "positionals", "env"] {
        let mut fields = allow();
        fields.insert(
            key.into(),
            match key {
                "options" => json!({"allow":["ok", ""]}),
                "positionals" => json!({"paths":""}),
                "env" => json!({"pass":["ok", ""]}),
                _ => json!(["ok", ""]),
            },
        );
        assert_eq!(reject(fields).problem, Problem::Text);
    }
}

#[test]
fn current_rule_schema_distinguishes_numeric_types_ranges_and_exact_enumerations() {
    for key in ["timeout_s", "max"] {
        for value in [
            json!(false),
            json!("1"),
            json!(1.0),
            json!(null),
            json!(-1),
            json!(u64::from(u32::MAX) + 1),
        ] {
            let mut fields = allow();
            if key == "max" {
                fields.insert("positionals".into(), json!({"max":value}));
            } else {
                fields.insert(key.into(), value.clone());
            }
            assert_eq!(
                reject(fields).problem,
                if value.is_i64() || value.is_u64() {
                    Problem::Range
                } else {
                    Problem::Type
                }
            );
        }
    }
    let mut fields = allow();
    fields.insert("timeout_s".into(), json!(0));
    assert_eq!(reject(fields).problem, Problem::Range);
    for effect in ["READ", "read ", "", "read-only"] {
        let mut fields = allow();
        fields.insert("effect".into(), json!(effect));
        assert!(ParsedAllowRule::decode(fields).is_err());
    }
    for paths in ["all", "WORKTREE", "worktree "] {
        let mut fields = allow();
        fields.insert("positionals".into(), json!({"paths":paths}));
        assert_eq!(reject(fields).problem, Problem::Range);
    }
}

#[test]
fn current_rule_schema_validates_environment_names_and_preserves_original_bad_item_indices() {
    for name in ["=value", "1BAD", "A-B", "A*", "é", "A B", &"A".repeat(257)] {
        let mut fields = allow();
        fields.insert("env".into(), json!({"pass":["GOOD", name]}));
        let error = reject(fields);
        assert_eq!(error.field, Some(Field::EnvPass));
        assert_eq!(error.index, Some(1));
    }
    let mut fields = allow();
    fields.insert(
        "env".into(),
        json!({"pass":["_", "a1", "Z_", "A".repeat(256)]}),
    );
    assert!(ParsedAllowRule::decode(fields).is_ok());
}
