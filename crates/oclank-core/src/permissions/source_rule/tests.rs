use super::*;
use std::error::Error;

fn deny() -> JsonObject {
    json!({"name":"deny", "executable":"/usr/bin/tool"})
        .as_object()
        .unwrap()
        .clone()
}

fn reject(fields: JsonObject) -> RuleSchemaError {
    ParsedDenyRule::decode(fields).err().unwrap()
}

#[test]
fn current_deny_schema_preserves_unconditional_omission_and_materializes_only_subcommands() {
    let rule = ParsedDenyRule::decode(deny()).unwrap();
    assert_eq!(
        rule.fields(),
        json!({"name":"deny", "executable":"/usr/bin/tool", "subcommands":[]})
            .as_object()
            .unwrap()
    );
    let mut fields = deny();
    fields.insert("any_arg".into(), json!(["", "*", "a b", "*"]));
    fields.insert("subcommands".into(), json!(["z", "*", "z", "two words"]));
    fields.insert("name".into(), json!(" label "));
    fields.insert("executable".into(), json!("unresolved selector text"));
    assert_eq!(
        ParsedDenyRule::decode(fields.clone()).unwrap().fields(),
        &fields
    );
    fields.insert("any_arg".into(), json!([]));
    assert_eq!(reject(fields).problem, Problem::Range);
}

#[test]
fn current_deny_schema_requires_exact_required_fields_and_array_element_types() {
    for key in ["name", "executable"] {
        let mut fields = deny();
        fields.remove(key);
        assert_eq!(reject(fields).problem, Problem::MissingField);
        for value in [json!(false), json!(0), json!(null), json!([]), json!({})] {
            let mut fields = deny();
            fields.insert(key.into(), value);
            assert_eq!(reject(fields).problem, Problem::Type);
        }
    }
    for key in ["subcommands", "any_arg"] {
        for value in [
            json!(false),
            json!(0),
            json!(null),
            json!("word"),
            json!({}),
        ] {
            let mut fields = deny();
            fields.insert(key.into(), value);
            assert_eq!(reject(fields).problem, Problem::Type);
        }
        let mut fields = deny();
        fields.insert(key.into(), json!(["ok", 3]));
        let error = reject(fields);
        assert_eq!(error.problem, Problem::Type);
        assert_eq!(error.index, Some(1));
    }
}

#[test]
fn current_deny_schema_refuses_every_launch_setting_and_unknown_key_without_exposing_it() {
    for key in [
        "effect",
        "options",
        "positionals",
        "network",
        "local_ipc",
        "cache_roots",
        "env",
        "timeout_s",
        "private-unknown-key",
    ] {
        let mut fields = deny();
        fields.insert(key.into(), json!("private-value"));
        let error = reject(fields);
        assert_eq!(error.problem, Problem::UnknownField);
        assert_eq!(error.field, None);
        assert!(!format!("{error:?} {error}").contains("private-"));
        assert!(error.source().is_none());
    }
}

#[test]
fn current_deny_schema_checks_decoded_utf8_byte_bounds_and_all_control_characters() {
    for (key, limit) in [("name", 256), ("executable", 4096)] {
        let mut fields = deny();
        fields.insert(key.into(), json!("é".repeat(limit / 2)));
        assert!(ParsedDenyRule::decode(fields.clone()).is_ok());
        fields.insert(key.into(), json!("é".repeat(limit / 2 + 1)));
        assert_eq!(reject(fields).problem, Problem::Text);
        for value in ["", "line\nvalue", "\0", "\u{7f}", "\u{85}", "\u{9f}"] {
            let mut fields = deny();
            fields.insert(key.into(), json!(value));
            assert_eq!(reject(fields).problem, Problem::Text);
        }
    }
}

#[test]
fn current_deny_schema_checks_each_original_predicate_item_before_any_deduplication() {
    for key in ["subcommands", "any_arg"] {
        for value in ["line\nvalue", "\u{85}", &"é".repeat(2049)] {
            let mut fields = deny();
            fields.insert(key.into(), json!(["same", "same", value]));
            let error = reject(fields);
            assert_eq!(error.problem, Problem::Text);
            assert_eq!(error.index, Some(2));
        }
        let mut fields = deny();
        fields.insert(key.into(), json!(["é".repeat(2048)]));
        assert!(ParsedDenyRule::decode(fields).is_ok());
    }
    let mut fields = deny();
    fields.insert("subcommands".into(), json!([""]));
    assert_eq!(reject(fields).problem, Problem::Text);
    let mut fields = deny();
    fields.insert("any_arg".into(), json!([""]));
    assert!(ParsedDenyRule::decode(fields).is_ok());
}
