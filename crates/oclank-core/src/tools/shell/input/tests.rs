use super::*;
use std::time::Duration;

fn parse(source: &str) -> ScriptInput {
    ScriptInput::parse(source, 5, &Redactor::new()).unwrap()
}

#[test]
fn literal_input_converts_without_a_shell_and_complex_input_pins_bin_sh() {
    let literal = parse("/bin/printf '%s' 'a b' ''");
    assert!(!literal.is_text());
    assert_eq!(literal.source(), None);
    assert_eq!(
        literal.execution_call().argv(),
        ["/bin/printf", "%s", "a b", ""]
    );
    assert_eq!(literal.execution_call().timeout(), Duration::from_secs(5));
    let source = "/bin/printf x | /bin/cat >out";
    let complex = parse(source);
    assert!(complex.is_text());
    assert_eq!(complex.source(), Some(source));
    assert_eq!(complex.execution_call().argv(), ["/bin/sh", "-c", source]);
    assert_eq!(
        complex.literal_programs().collect::<Vec<_>>(),
        ["/bin/printf", "/bin/cat"]
    );
}

#[test]
fn raw_credentials_precede_parser_errors_and_decoded_values_are_screened() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-fixture-credential").unwrap();
    for source in [
        "printf 'held-fixture-credential",
        "printf 'held-fixture-'credential",
        "printf 'held-fixture-'credential | cat",
        "TOOL='held-fixture-'credential; printf x",
        "printf x >'held-fixture-'credential",
        "\"$TOOL\" 'held-fixture-'credential",
    ] {
        assert_eq!(
            ScriptInput::parse(source, 5, &redactor).err(),
            Some(ScriptInputError::Credential),
            "{source}"
        );
    }
}

#[test]
fn lexical_refusal_is_not_a_successful_unresolved_fallback() {
    assert!(matches!(
        ScriptInput::parse("function f\n{ printf body; }", 5, &Redactor::new()).err(),
        Some(ScriptInputError::Unsupported(_))
    ));
    assert_eq!(
        ScriptInput::parse("printf 'unterminated", 5, &Redactor::new()).err(),
        Some(ScriptInputError::Syntax)
    );
    let dynamic = parse("\"$TOOL\" arg; printf later");
    assert!(dynamic.is_text());
    assert_eq!(
        dynamic.literal_programs().collect::<Vec<_>>(),
        [] as [&str; 0]
    );
}

#[test]
fn source_and_timeout_bounds_precede_retention_and_fixed_wrapper_is_additional() {
    for (source, timeout) in [("", 5), ("x\0y", 5), ("printf x", 0), ("printf x", 3601)] {
        assert_eq!(
            ScriptInput::parse(source, timeout, &Redactor::new()).err(),
            Some(ScriptInputError::Bounds)
        );
    }
    let oversized = "x".repeat(MAX_BYTES + 1);
    assert_eq!(
        ScriptInput::parse(&oversized, 5, &Redactor::new()).err(),
        Some(ScriptInputError::Bounds)
    );
    let source = format!("printf x;{}", " ".repeat(MAX_BYTES - 18));
    let input = parse(&source);
    assert_eq!(input.source().unwrap().len(), MAX_BYTES - 9);
    assert_eq!(
        input
            .execution_call()
            .argv()
            .iter()
            .map(String::len)
            .sum::<usize>(),
        MAX_BYTES
    );
    assert_eq!(
        ScriptInput::parse(&(source + " "), 5, &Redactor::new()).err(),
        Some(ScriptInputError::Bounds)
    );
    let literal = parse(&"x".repeat(MAX_BYTES));
    assert!(!literal.is_text());
    assert_eq!(literal.execution_call().argv()[0].len(), MAX_BYTES);
}

#[test]
fn dialect_sensitive_words_cannot_claim_literal_argv_equivalence() {
    for source in [
        "printf $'a\\nb'",
        "printf $\"message\"",
        "printf {a,b}",
        "printf {1..3}",
    ] {
        assert!(
            matches!(
                ScriptInput::parse(source, 5, &Redactor::new()).err(),
                Some(ScriptInputError::Unsupported(_))
            ),
            "{source}"
        );
    }
    let quoted = parse(r#"/bin/printf '%s' '$' '{a,b}' "a{b,c}" \{x\}"#);
    assert!(!quoted.is_text());
    assert_eq!(
        quoted.execution_call().argv(),
        ["/bin/printf", "%s", "$", "{a,b}", "a{b,c}", "{x}"]
    );
}

#[test]
fn private_script_input_leaves_the_live_schema_unchanged() {
    let fields = serde_json::from_value(serde_json::json!({"script":"printf x"})).unwrap();
    assert!(ShellCall::validate(&fields).is_err());
    assert!(
        ShellCall::spec().parameters["properties"]
            .get("script")
            .is_none()
    );
}

#[test]
fn decoded_prefix_assignment_keeps_credential_pattern_context_without_known_values() {
    let source = "TOKEN='abcd'efghijklmnop /bin/true";
    assert_eq!(
        ScriptInput::parse(source, 5, &Redactor::new()).err(),
        Some(ScriptInputError::Credential)
    );
}

#[test]
fn decoded_standalone_assignment_keeps_credential_pattern_context_without_known_values() {
    let source = "TOKEN='abcd'efghijklmnop; /bin/true";
    assert_eq!(
        ScriptInput::parse(source, 5, &Redactor::new()).err(),
        Some(ScriptInputError::Credential)
    );
}

#[test]
fn unknown_assignment_expansions_do_not_join_fragments_into_an_invented_value() {
    for source in [
        "TOKEN='abcd'$SUFFIX'efghijklmnop' /bin/true",
        "TOKEN='abcd'$SUFFIX'efghijklmnop'; /bin/true",
        "LABEL='abcd'efghijklmnop /bin/true",
        "TOKEN= /bin/true",
        "TOKEN='abcd'*$SUFFIX'efghijklmnop' /bin/true",
        "TOKEN='abcd'*short /bin/true",
        "TOKEN='abcd'*' efghijklmnop' /bin/true",
        "TOKEN='abcd'*exampleefghijklmnop /bin/true",
        "TOKEN_SUFFIX='abcd'*efghijklmnop /bin/true",
    ] {
        assert!(
            ScriptInput::parse(source, 5, &Redactor::new()).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn assignment_wildcards_keep_prefix_credential_pattern_context() {
    for suffix in ["*", "?", "[ab]", "[", "]"] {
        let source = format!("TOKEN='abcd'efghijklmnop{suffix} /bin/true");
        assert_eq!(
            ScriptInput::parse(&source, 5, &Redactor::new()).err(),
            Some(ScriptInputError::Credential),
            "{source}"
        );
    }
}

#[test]
fn assignment_wildcards_keep_standalone_credential_pattern_context() {
    for suffix in ["*", "?", "[ab]", "[", "]"] {
        let source = format!("TOKEN='abcd'efghijklmnop{suffix}; /bin/true");
        assert_eq!(
            ScriptInput::parse(&source, 5, &Redactor::new()).err(),
            Some(ScriptInputError::Credential),
            "{source}"
        );
    }
}

#[test]
fn assignment_wildcards_do_not_make_genuine_expansions_literal() {
    for source in [
        "TOKEN='abcd'$SUFFIX'efghijklmnop*' /bin/true",
        "TOKEN='abcd'$SUFFIX'efghijklmnop?'; /bin/true",
        "TOKEN='abcd'$SUFFIX'efghijklmnop[ab]' /bin/true",
        "LABEL=~/* /bin/true",
        "LABEL=:~ /bin/true",
    ] {
        assert!(
            ScriptInput::parse(source, 5, &Redactor::new()).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn quoted_tilde_prefixes_retain_known_credentials_in_both_assignment_forms() {
    for (spelling, value) in [
        ("~'abcd'efghijklmnop", "~abcdefghijklmnop"),
        ("~\"abcd\"efghijklmnop", "~abcdefghijklmnop"),
        (":~'abcd'efghijklmnop", ":~abcdefghijklmnop"),
        ("~''/abcdefghijklmnop", "~/abcdefghijklmnop"),
        (":~''/abcdefghijklmnop", ":~/abcdefghijklmnop"),
    ] {
        let mut redactor = Redactor::new();
        redactor.add_known_value(value).unwrap();
        for separator in [" ", "; "] {
            let source = format!("LABEL={spelling}{separator}/bin/true");
            assert_eq!(
                ScriptInput::parse(&source, 5, &redactor).err(),
                Some(ScriptInputError::Credential),
                "{source}"
            );
        }
    }
}

#[test]
fn complete_assignment_values_keep_internal_punctuation_in_credential_patterns() {
    for spelling in ["*", "?", "[ab]", "[", "]", r"\'", r#"\""#, r"\\", r#"\'\""#] {
        for separator in [" ", "; "] {
            let source = format!("TOKEN='abcd'{spelling}efghijklmnop{separator}/bin/true");
            assert_eq!(
                ScriptInput::parse(&source, 5, &Redactor::new()).err(),
                Some(ScriptInputError::Credential),
                "{source}"
            );
        }
    }
}

#[test]
fn raw_credential_screen_precedes_actionable_unsupported_refusal() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("known-private-value").unwrap();
    assert_eq!(
        ScriptInput::parse("native `known-private-value`", 5, &redactor).err(),
        Some(ScriptInputError::Credential)
    );
}

#[test]
fn source_display_is_lossless_bounded_and_withholds_decoded_credentials_or_parse_failures() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("held-private-value").unwrap();
    let source = "/bin/printf '%s' 'a b'; /bin/true";
    assert_eq!(
        script_source_preview(source, &redactor),
        Some(format!(
            "shell script: {}",
            serde_json::to_string(source).unwrap()
        ))
    );
    for source in [
        "/bin/printf held-private-value; /bin/true",
        "TOKEN='abcd'efghijklmnop* /bin/true",
        "native <<END",
        "native `native`",
    ] {
        assert_eq!(script_source_preview(source, &redactor), None, "{source}");
    }
    assert_eq!(
        script_source_preview(&"x".repeat(MAX_BYTES + 1), &redactor),
        None
    );
    let dynamic = "TOKEN=abcd$UNKNOWN'efghijklmnop'; /bin/true";
    assert!(script_source_preview(dynamic, &redactor).is_some());
}
