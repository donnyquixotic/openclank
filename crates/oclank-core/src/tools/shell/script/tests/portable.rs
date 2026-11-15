//! Portable refusals and special-builtin persistence bound the facts returned by the parser.

use super::*;

#[test]
fn assignment_hash_tokens_cannot_hide_a_command_or_substitution() {
    for source in [
        "X=# printf visible",
        "X=#$(printf hidden)",
        "printf 'option=#data'",
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    let escaped = text(r"X=\# printf visible");
    assert_eq!(
        escaped.commands,
        vec![prefix("printf", vec![literal("visible")])]
    );
    assert_eq!(
        escaped.assignments,
        vec![Assignment {
            name: "X".into(),
            value: literal("#")
        }]
    );
}

#[test]
fn double_quoted_parameter_operands_are_unsupported_even_when_plain_or_nested() {
    for source in [
        r#"printf "${REVIEW_UNSET:-a\qb}""#,
        r#"printf "${REVIEW_UNSET:-${OTHER_UNSET:-a\qb}}""#,
        r#"printf "${REVIEW_UNSET:-fallback}""#,
        r#"printf "${REVIEW_UNSET:-$(printf hidden)}""#,
        r#"printf "${REVIEW_UNSET:-}""#,
        r#"printf "${VALUE:=fallback}""#,
        r#"printf "${VALUE:+fallback}""#,
        r#"printf "${VALUE:?fallback}""#,
        r#"printf "${VALUE%tail}""#,
        r#"printf "${VALUE%%tail}""#,
        r#"printf "${VALUE#head}""#,
        r#"printf "${VALUE##head}""#,
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    assert_eq!(
        classify(r#"printf "a\qb""#).unwrap(),
        Classified::Argv(vec!["printf".into(), "a\\qb".into()])
    );
    let variables = text(r#"printf "$VALUE" "${VALUE}""#);
    assert_eq!(
        variables.commands,
        vec![prefix(
            "printf",
            vec![Word::Expanded(vec![]), Word::Expanded(vec![])]
        )]
    );
    let independent = text(r#"printf "$(printf '%s' 'a\qb')""#);
    assert_eq!(
        independent.commands[0],
        Command::Unresolved {
            words: vec![literal("printf"), literal("%s"), literal("a\\qb")],
            reason: Unresolved::Substitution,
        }
    );
}

#[test]
fn prefixed_assignments_on_every_posix_special_builtin_invalidate_later_lookup() {
    for builtin in [
        ":", ".", "break", "continue", "eval", "exec", "exit", "export", "readonly", "return",
        "set", "shift", "times", "trap", "unset",
    ] {
        let source = format!("PATH=/else {builtin}; curl target");
        let analysis = text(&source);
        assert_eq!(
            analysis.commands.last(),
            Some(&Command::Unresolved {
                words: vec![literal("curl"), literal("target")],
                reason: Unresolved::Context,
            }),
            "{source}"
        );
    }
    let non_path = text("X=value :; curl target");
    assert!(matches!(
        non_path.commands[1],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    let temporary = text("X=value printf one; curl target");
    assert_eq!(
        temporary.commands[1],
        prefix("curl", vec![literal("target")])
    );
}

#[test]
fn continue_assignments_invalidate_all_loop_iterations_and_following_commands() {
    let analysis =
        text("for x in one two; do curl target; PATH=/else continue; done; printf after");
    assert!(analysis.commands.iter().all(|command| matches!(
        command,
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    )));
    assert_eq!(
        analysis.commands[0],
        Command::Unresolved {
            words: vec![literal("curl"), literal("target")],
            reason: Unresolved::Context,
        }
    );
}

#[test]
fn function_keyword_extension_never_suppresses_a_posix_command() {
    for source in ["function f\n{ printf body; }", "printf function"] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    let ordinary = text("f() { printf body; }; f");
    assert_eq!(
        ordinary.commands[0],
        Command::Unresolved {
            words: vec![literal("printf"), literal("body")],
            reason: Unresolved::Function,
        }
    );
    assert_eq!(
        ordinary.commands[1],
        Command::Unresolved {
            words: vec![literal("f")],
            reason: Unresolved::Indirect,
        }
    );
}

#[test]
fn only_one_digit_io_descriptors_have_portable_fact_boundaries() {
    for source in [
        "printf '%s' 12>&1",
        "printf '%s' 01>&1",
        "printf '%s' 00>out",
        "printf '12>'",
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    let portable = text("printf '%s' value 2>&1");
    assert_eq!(
        portable.commands,
        vec![prefix("printf", vec![literal("%s"), literal("value")])]
    );
    assert_eq!(portable.redirections[0].descriptor, Some(2));
    let separated = text("printf '%s' 12 >&1");
    assert_eq!(
        separated.commands,
        vec![prefix("printf", vec![literal("%s"), literal("12")])]
    );
    assert_eq!(separated.redirections[0].descriptor, None);
}

#[test]
fn assignment_metacharacters_are_literal_while_command_arguments_remain_unknown() {
    let analysis = text("X=*?[]; printf * ? [ab]");
    assert_eq!(
        analysis.assignments,
        vec![Assignment {
            name: "X".into(),
            value: literal("*?[]")
        }]
    );
    let Command::Prefix { arguments, .. } = &analysis.commands[0] else {
        panic!("literal printf prefix")
    };
    assert_eq!(arguments.len(), 3);
    assert!(
        arguments
            .iter()
            .all(|word| matches!(word, Word::Expanded(_)))
    );
}

#[test]
fn assignment_tilde_positions_preserve_genuine_expansion_uncertainty() {
    for (source, expected) in [
        ("X=~; printf x", Word::Expanded(vec![])),
        ("X=:~; printf x", Word::Expanded(vec![":".into()])),
        ("X=~:~; printf x", Word::Expanded(vec![":".into()])),
        ("X=~/*; printf x", Word::Expanded(vec!["/*".into()])),
        ("X=':'~; printf x", literal(":~")),
        ("X=''~; printf x", literal("~")),
        ("X=foo~bar; printf x", literal("foo~bar")),
        (r"X=\~; printf x", literal("~")),
    ] {
        let analysis = text(source);
        assert_eq!(analysis.assignments[0].value, expected, "{source}");
    }
}

#[test]
fn quoted_bytes_before_a_tilde_prefix_delimiter_prevent_expansion() {
    for (source, value) in [
        ("X=~'abcd'efghijklmnop; printf x", "~abcdefghijklmnop"),
        ("X=:~'abcd'efghijklmnop; printf x", ":~abcdefghijklmnop"),
        ("X=~''/x; printf x", "~/x"),
        ("X=~\"\"/x; printf x", "~/x"),
        (r"X=~\/x; printf x", "~/x"),
        ("X=:~''/x; printf x", ":~/x"),
    ] {
        let analysis = text(source);
        assert_eq!(analysis.assignments[0].value, literal(value), "{source}");
    }
    for source in ["X=~/'x'; printf x", "X=:~/'x'; printf x"] {
        let analysis = text(source);
        assert!(
            matches!(analysis.assignments[0].value, Word::Expanded(_)),
            "{source}"
        );
    }
}
