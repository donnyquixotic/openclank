//! Refused lexer discrepancies and repeated lookup contexts never become invented command facts.

use super::*;

#[test]
fn non_posix_whitespace_never_changes_literal_argument_boundaries() {
    for separator in [
        '\r', '\u{b}', '\u{c}', '\u{85}', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2028}', '\u{2029}',
        '\u{202f}', '\u{205f}', '\u{3000}',
    ] {
        for source in [
            format!("printf a{separator}b"),
            format!("printf 'a{separator}b'"),
            format!("printf \"a{separator}b\""),
        ] {
            assert_eq!(
                classify(&source),
                Err(InvalidScript::Unsupported),
                "{source:?}"
            );
        }
    }
    assert_eq!(
        classify("printf\ta\tb\n").unwrap(),
        Classified::Argv(vec!["printf".into(), "a".into(), "b".into()])
    );
}

#[test]
fn backtick_decoding_cannot_hide_a_dropped_trailing_backslash() {
    for source in [
        r"printf `printf '%s' foo\\`",
        r#"printf "$(printf `printf '%s' foo\\`)""#,
        "printf `id`",
        "printf 'literal`data'",
        "cat <<'END'\n`literal`\nEND\n",
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source:?}"
        );
    }
    assert!(matches!(
        classify("printf \"$(printf '%s' foo)\""),
        Ok(Classified::Text(_))
    ));
}

#[test]
fn loop_lookup_mutations_downgrade_earlier_iterations_and_following_commands() {
    for loop_source in [
        "for x in one two; do curl target; PATH=/else; done",
        "for PATH in /one /two; do curl target; done",
        "while curl target; do printf body; PATH=/else; done",
        "until curl target; do printf body; PATH=/else; done",
        "while curl target; PATH=/else; do printf body; done",
        "until curl target; PATH=/else; do printf body; done",
    ] {
        let source = format!("printf before; {loop_source}; printf after");
        let analysis = text(&source);
        assert_eq!(
            analysis.commands[0],
            prefix("printf", vec![literal("before")])
        );
        assert_eq!(
            analysis.commands[1],
            Command::Unresolved {
                words: vec![literal("curl"), literal("target")],
                reason: Unresolved::Context,
            },
            "{source}"
        );
        assert!(
            analysis.commands[1..].iter().all(|command| matches!(
                command,
                Command::Unresolved {
                    reason: Unresolved::Context,
                    ..
                }
            )),
            "{source}"
        );
    }
}

#[test]
fn loop_function_definitions_invalidate_prior_lookup_but_keep_function_evidence() {
    let analysis =
        text("for x in one two; do curl target; curl() { printf hidden; }; done; printf after");
    assert_eq!(
        analysis.commands[0],
        Command::Unresolved {
            words: vec![literal("curl"), literal("target")],
            reason: Unresolved::Context,
        }
    );
    assert!(matches!(
        analysis.commands[1],
        Command::Unresolved {
            reason: Unresolved::Function,
            ..
        }
    ));
    assert_eq!(
        analysis.commands[2],
        Command::Unresolved {
            words: vec![literal("printf"), literal("after")],
            reason: Unresolved::Context,
        }
    );
}

#[test]
fn mutations_contained_in_loop_subshells_or_background_jobs_stay_local() {
    for source in [
        "for x in one two; do (PATH=/else); curl target; done; printf after",
        "while curl target; do PATH=/else & printf body; done; printf after",
        "until curl target; do (PATH=/else); printf body; done; printf after",
    ] {
        let analysis = text(source);
        assert!(
            analysis
                .commands
                .iter()
                .all(|command| matches!(command, Command::Prefix { .. })),
            "{source}"
        );
        assert_eq!(
            analysis.commands.last(),
            Some(&prefix("printf", vec![literal("after")]))
        );
    }
}

#[test]
fn arithmetic_unary_recursion_is_rejected_before_recursive_parsing() {
    let source = format!("printf $(({}1))", "!".repeat(900));
    assert_eq!(classify(&source), Err(InvalidScript::Complexity));
}

#[test]
fn supported_arithmetic_boundaries_fit_a_half_megabyte_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let operators = MAX_ARITHMETIC_OPERATORS;
            let nesting = MAX_OPENERS - 2;
            for body in [
                format!("{}1", "! ".repeat(operators)),
                format!("{}1", "~".repeat(operators)),
                format!("{}1", "x=".repeat(operators)),
                format!("{}1", "1**".repeat(operators / 2)),
                format!("{}1", "1+".repeat(operators)),
                format!("{}1", "1?1:".repeat(operators / 2)),
                format!(
                    "{}{}1{}",
                    "(".repeat(nesting),
                    "! ".repeat(operators),
                    ")".repeat(nesting)
                ),
            ] {
                let source = format!("printf $(({body}))");
                assert!(classify(&source).is_ok(), "{source}");
            }
            for operator in ["!", "~", "+", "-", "*", "=", "?", "/", "|", ","] {
                let source = format!(
                    "printf $(({}1))",
                    format!("{operator} ").repeat(operators + 1)
                );
                assert_eq!(
                    classify(&source),
                    Err(InvalidScript::Complexity),
                    "{source}"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn unicode_identifier_extensions_cannot_hide_literal_command_words() {
    for source in [
        "é=foo printf hi",
        "for é in one; do printf hidden; done",
        "é() { printf hidden; }; printf after",
        "printf $é",
        "printf ${é:-fallback}",
        "printf ${é:=fallback}",
        "printf ${é:+fallback}",
        "printf ${é:?fallback}",
        "printf ${#é}",
        "printf ${é%tail}",
        "printf ${é%%tail}",
        "printf ${é#head}",
        "printf ${é##head}",
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    assert_eq!(
        classify("printf 'é=foo' é 界").unwrap(),
        Classified::Argv(vec![
            "printf".into(),
            "é=foo".into(),
            "é".into(),
            "界".into()
        ])
    );
}
