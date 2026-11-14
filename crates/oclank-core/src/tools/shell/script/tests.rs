use super::*;
use proptest::prelude::*;

fn literal(value: &str) -> Word {
    Word::Literal(value.into())
}
fn prefix(program: &str, arguments: Vec<Word>) -> Command {
    Command::Prefix {
        program: program.into(),
        arguments,
    }
}
fn text(source: &str) -> Analysis {
    let Classified::Text(analysis) = classify(source).unwrap() else {
        panic!("shell text expected: {source}")
    };
    analysis
}

#[test]
fn literal_words_use_posix_quote_removal_without_shell_expansion() {
    for (source, expected) in [
        (
            "printf '%s' 'a b' \"c d\" e\\ f ''",
            vec!["printf", "%s", "a b", "c d", "e f", ""],
        ),
        (
            "printf '%s' 'a|b;$(x)*' \"*?[]~\"",
            vec!["printf", "%s", "a|b;$(x)*", "*?[]~"],
        ),
        (
            "printf \"a\\q\" '\\n' 界",
            vec!["printf", "a\\q", "\\n", "界"],
        ),
        (
            "\n# leading\nprintf 'done' # trailing\n",
            vec!["printf", "done"],
        ),
        ("printf he\"ld\"'-value'", vec!["printf", "held-value"]),
        ("printf a#b", vec!["printf", "a#b"]),
    ] {
        assert_eq!(
            classify(source).unwrap(),
            Classified::Argv(expected.into_iter().map(str::to_owned).collect()),
            "{source}"
        );
    }
}

#[test]
fn syntax_and_expansion_prevent_accidental_direct_argv_conversion() {
    for source in [
        "printf x;",
        "printf x | cat",
        "! printf x",
        "printf x && true",
        "printf x &",
        "X=one printf x",
        "printf x >out",
        "printf $VALUE",
        "printf ~",
        "printf *.rs",
        "printf [ab]",
        "printf `id`",
        "(printf x)",
        "{ printf x; }",
        "''",
    ] {
        assert!(
            matches!(classify(source), Ok(Classified::Text(_))),
            "{source}"
        );
    }
}

#[test]
fn literal_prefixes_survive_dynamic_arguments_without_inventing_their_values() {
    let analysis = text("curl \"$URL\" --output=\"$DEST\" | grep '*.txt'");
    assert_eq!(
        analysis.commands,
        vec![
            prefix(
                "curl",
                vec![
                    Word::Expanded(vec![]),
                    Word::Expanded(vec!["--output=".into()])
                ]
            ),
            prefix("grep", vec![literal("*.txt")]),
        ]
    );
    assert_eq!(analysis.redirections, []);
}

#[test]
fn all_list_pipeline_and_conditional_members_remain_screenable() {
    let analysis = text("printf x | curl target && git push --force || printf failed; grep x file");
    assert_eq!(
        analysis.commands,
        vec![
            prefix("printf", vec![literal("x")]),
            prefix("curl", vec![literal("target")]),
            prefix("git", vec![literal("push"), literal("--force")]),
            prefix("printf", vec![literal("failed")]),
            prefix("grep", vec![literal("x"), literal("file")]),
        ]
    );
}

#[test]
fn dynamic_executables_and_indirect_execution_are_explicitly_unresolved() {
    let analysis = text("\"$TOOL\" arg; curl later");
    assert!(
        matches!(&analysis.commands[0],Command::Unresolved {reason:Unresolved::Dynamic,words} if words==&vec![Word::Expanded(vec![]),literal("arg")])
    );
    assert!(matches!(
        &analysis.commands[1],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    let indirect = text("eval 'printf x'; curl later");
    assert!(matches!(
        &indirect.commands[0],
        Command::Unresolved {
            reason: Unresolved::Indirect,
            ..
        }
    ));
    assert!(matches!(
        &indirect.commands[1],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
}

#[test]
fn dynamic_subcommands_and_any_arg_words_keep_their_unknown_positions() {
    let analysis = text("git \"$SUBCOMMAND\" --flag; curl --upload-file \"$FILE\"");
    assert_eq!(
        analysis.commands,
        vec![
            prefix("git", vec![Word::Expanded(vec![]), literal("--flag")]),
            prefix(
                "curl",
                vec![literal("--upload-file"), Word::Expanded(vec![])]
            ),
        ]
    );
}

#[test]
fn literal_and_unknown_redirect_destinations_remain_distinct() {
    let analysis = text("cat <input 2>out 3>>log 4<>both 5>|forced 6<&0 7>&2 >\"$DEST\" >/outside");
    assert_eq!(analysis.commands, vec![prefix("cat", vec![])]);
    let kinds = analysis
        .redirections
        .iter()
        .map(|r| r.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            RedirectionKind::Read,
            RedirectionKind::Write,
            RedirectionKind::Append,
            RedirectionKind::ReadWrite,
            RedirectionKind::Clobber,
            RedirectionKind::DupRead,
            RedirectionKind::DupWrite,
            RedirectionKind::Write,
            RedirectionKind::Write
        ]
    );
    assert_eq!(analysis.redirections[0].descriptor, None);
    assert_eq!(analysis.redirections[1].descriptor, Some(2));
    assert_eq!(analysis.redirections[7].target, Word::Expanded(vec![]));
    assert_eq!(analysis.redirections[8].target, literal("/outside"));
}

#[test]
fn quoted_heredoc_is_data_and_unquoted_substitution_is_unresolved() {
    let quoted = text("cat <<'END'\n$(curl hidden)\nEND\n");
    assert_eq!(quoted.commands, vec![prefix("cat", vec![])]);
    assert_eq!(quoted.redirections[0].kind, RedirectionKind::HereDoc);
    assert_eq!(quoted.redirections[0].target, literal("$(curl hidden)\n"));
    let expanded = text("cat <<END\n$(curl hidden)\nEND\n");
    assert!(matches!(
        &expanded.commands[0],
        Command::Unresolved {
            reason: Unresolved::Substitution,
            ..
        }
    ));
    assert_eq!(expanded.commands[1], prefix("cat", vec![]));
    assert!(matches!(expanded.redirections[0].target, Word::Expanded(_)));
}

#[test]
fn substitutions_do_not_hide_literal_redirects_or_become_fake_executables() {
    let analysis = text("printf \"$(cat </outside)\"");
    assert_eq!(analysis.redirections[0].target, literal("/outside"));
    assert!(matches!(
        &analysis.commands[0],
        Command::Unresolved {
            reason: Unresolved::Substitution,
            ..
        }
    ));
    assert_eq!(
        analysis.commands[1],
        prefix("printf", vec![Word::Expanded(vec![])])
    );
}

#[test]
fn function_and_alias_effects_cannot_inherit_a_false_literal_lookup() {
    let function = text("f() { curl hidden; }; printf before; f; curl after");
    assert!(matches!(
        &function.commands[0],
        Command::Unresolved {
            reason: Unresolved::Function,
            ..
        }
    ));
    assert_eq!(
        function.commands[1],
        prefix("printf", vec![literal("before")])
    );
    assert!(matches!(
        &function.commands[2],
        Command::Unresolved {
            reason: Unresolved::Indirect,
            ..
        }
    ));
    assert!(matches!(
        &function.commands[3],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    let alias = text("alias curl='printf alias'; curl arg");
    assert!(
        alias
            .commands
            .iter()
            .all(|command| matches!(command, Command::Unresolved { .. }))
    );
}

#[test]
fn context_mutation_is_local_to_subshells_and_command_prefix_assignments() {
    let cd = text("cd sub; curl arg");
    assert!(
        cd.commands
            .iter()
            .all(|command| matches!(command, Command::Unresolved { .. }))
    );
    let local = text("(cd sub; curl arg); printf outside");
    assert_eq!(
        local.commands[2],
        prefix("printf", vec![literal("outside")])
    );
    let prefix_assignment = text("PATH=/else curl arg; printf normal");
    assert!(matches!(
        &prefix_assignment.commands[0],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    assert_eq!(
        prefix_assignment.commands[1],
        prefix("printf", vec![literal("normal")])
    );
    let permanent = text("PATH=/else; curl arg");
    assert!(matches!(
        &permanent.commands[0],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
}

#[test]
fn expansion_side_effects_do_not_claim_the_original_path_context() {
    for source in [
        "printf ${PATH:=/else}; curl arg",
        "printf $((PATH=1)); curl arg",
    ] {
        assert!(
            text(source).commands.iter().all(|command| matches!(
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
fn control_flow_retains_every_possible_literal_command_and_auxiliary_word() {
    let analysis = text(
        "if true; then curl a; else grep b; fi; for x in one two; do printf x; done; case x in a) curl c;; *) grep d;; esac",
    );
    let names = analysis
        .commands
        .iter()
        .map(|command| match command {
            Command::Prefix { program, .. } => program.as_str(),
            Command::Unresolved { .. } => panic!("literal prefix"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec!["true", "curl", "grep", "printf", "curl", "grep"]
    );
    assert!(analysis.other_words.contains(&literal("one")));
    assert!(analysis.other_words.contains(&literal("two")));
    assert!(analysis.other_words.contains(&literal("a")));
}

#[test]
fn bounded_input_and_complexity_are_rejected_before_recursive_parsing() {
    for source in [
        String::new(),
        "x\0y".into(),
        "x".repeat(MAX_SCRIPT_BYTES + 1),
    ] {
        assert_eq!(classify(&source), Err(InvalidScript::Input));
    }
    for source in [
        "(".repeat(MAX_OPENERS + 1),
        "if true; then ".repeat(MAX_OPENERS + 1),
        "x ".repeat(MAX_TOKENS),
        format!("printf {}", "x ".repeat(super::super::MAX_WORDS)),
    ] {
        assert_eq!(classify(&source), Err(InvalidScript::Complexity));
    }
    assert!(classify(&"x".repeat(MAX_SCRIPT_BYTES)).is_ok());
    assert_eq!(classify("printf 'unfinished"), Err(InvalidScript::Syntax));
    assert_eq!(classify("if true; then"), Err(InvalidScript::Syntax));
}

#[test]
fn private_classification_does_not_offer_or_validate_script_execution() {
    assert!(
        super::super::ShellCall::validate(
            &serde_json::from_value(serde_json::json!({"script":"printf x"})).unwrap()
        )
        .is_err()
    );
    assert!(
        super::super::ShellCall::spec().parameters["properties"]
            .get("script")
            .is_none()
    );
}

proptest! {
    #[test]
    fn arbitrary_bounded_source_never_invents_an_invalid_literal_argv(source in ".{0,256}") {
        if let Ok(Classified::Argv(argv))=classify(&source) {
            let args = serde_json::from_value(serde_json::json!({"argv":argv})).unwrap();
            prop_assert!(super::super::ShellCall::validate(&args).is_ok());
        }
    }
}

#[test]
fn pipeline_members_start_from_the_same_context_but_later_context_is_uncertain() {
    let analysis = text("cd sub | curl arg; printf later");
    assert_eq!(analysis.commands[1], prefix("curl", vec![literal("arg")]));
    assert!(matches!(
        analysis.commands[2],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
}

#[test]
fn escaped_newlines_never_produce_incorrect_argv_or_deny_facts() {
    for source in [
        "printf a\\\nb",
        "cur\\\nl target",
        "printf 'a\\\nb'",
        "printf \"a\\\nb\"",
    ] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
}

#[test]
fn background_context_changes_stay_local_and_compound_redirects_precede_the_body() {
    let background = text("cd sub && curl arg & printf outside");
    assert!(matches!(
        background.commands[1],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    assert_eq!(
        background.commands[2],
        prefix("printf", vec![literal("outside")])
    );
    let redirected = text("{ curl target; } >\"${PATH:=out}\"");
    assert!(matches!(
        redirected.commands[0],
        Command::Unresolved {
            reason: Unresolved::Context,
            ..
        }
    ));
    assert!(matches!(
        redirected.redirections[0].target,
        Word::Expanded(_)
    ));
}

#[test]
fn a_trailing_unpaired_backslash_never_disappears_from_command_facts() {
    for source in ["printf foo\\", "cur\\"] {
        assert_eq!(
            classify(source),
            Err(InvalidScript::Unsupported),
            "{source}"
        );
    }
    assert_eq!(
        classify("printf foo\\\\").unwrap(),
        Classified::Argv(vec!["printf".into(), "foo\\".into()])
    );
}

#[test]
fn tilde_expansion_depends_on_word_position_quoting_and_assignment_context() {
    assert_eq!(
        classify("printf foo~bar ''~ a:~").unwrap(),
        Classified::Argv(vec![
            "printf".into(),
            "foo~bar".into(),
            "~".into(),
            "a:~".into()
        ])
    );
    let expanded = text("X=/bin:~; printf ok");
    assert_eq!(
        expanded.other_words,
        vec![Word::Expanded(vec!["/bin:".into()])]
    );
    let quoted = text("X='/bin:'~; printf ok");
    assert_eq!(quoted.other_words, vec![literal("/bin:~")]);
}
