//! Unsupported syntax cannot hide commands or invent literal bytes in the bounded script subset.

use super::*;

#[test]
fn quoted_parameter_operands_cannot_hide_substitution_commands() {
    for source in [
        r#"printf "${REVIEW_UNSET:-'$(printf hidden)'}""#,
        r#"printf "${REVIEW_UNSET:-${OTHER_UNSET:-'$(printf hidden)'}}""#,
        r#"printf "${REVIEW_UNSET:-"$(printf hidden)"}""#,
    ] {
        assert!(
            matches!(classify(source), Err(InvalidScript::Unsupported(_))),
            "{source}"
        );
    }
}

#[test]
fn tab_stripping_heredocs_never_change_executable_spelling() {
    let source = "cat <<-EOF\n$(printf\thidden)\nEOF\n";
    assert!(matches!(
        classify(source),
        Err(InvalidScript::Unsupported(_))
    ));
}

#[test]
fn heredoc_normalization_cannot_create_an_unbudgeted_arithmetic_opener() {
    let source = format!("cat <<-EOF\n$(\t({}1))\nEOF\n", "!".repeat(900));
    assert!(matches!(
        classify(&source),
        Err(InvalidScript::Unsupported(_))
    ));
}

#[test]
fn unquoted_heredoc_escapes_never_become_invented_literal_bytes() {
    let source = "cat <<EOF\na\\\"b\nEOF\n";
    assert!(matches!(
        classify(source),
        Err(InvalidScript::Unsupported(_))
    ));
}

#[test]
fn heredoc_tokens_are_refused_even_in_quoted_text_or_arithmetic() {
    for source in [
        "cat <<'EOF'\nliteral\nEOF\n",
        "printf '<<'",
        "printf '<<-'",
        "printf $((1<<2))",
    ] {
        assert!(
            matches!(classify(source), Err(InvalidScript::Unsupported(_))),
            "{source}"
        );
    }
}

#[test]
fn undelimited_bang_never_changes_the_command_spelling() {
    for source in ["!printf x", "printf '!printf'", "printf $((!1))"] {
        assert!(
            matches!(classify(source), Err(InvalidScript::Unsupported(_))),
            "{source}"
        );
    }
    let analysis = text("! printf x");
    assert_eq!(
        analysis.commands,
        vec![prefix("printf", vec![literal("x")])]
    );
    assert!(matches!(
        classify("printf $((! 1))"),
        Ok(Classified::Text(_))
    ));
}

#[test]
fn arithmetic_unicode_names_are_unsupported_in_every_operand_position() {
    for source in [
        "printf $((é))",
        "printf $((é=1))",
        "printf $((1+é))",
        "printf $((++é))",
        "printf $((é++))",
        "printf $((1?é:2))",
    ] {
        assert!(
            matches!(classify(source), Err(InvalidScript::Unsupported(_))),
            "{source}"
        );
    }
    assert!(matches!(
        classify("printf $((value+1))"),
        Ok(Classified::Text(_))
    ));
}

#[test]
fn useful_pipeline_redirection_and_parameter_subset_keeps_exact_facts() {
    let analysis = text(r#"printf "%s" ${REVIEW_UNSET:-fallback} | grep data >out"#);
    assert_eq!(
        analysis.commands,
        vec![
            prefix(
                "printf",
                vec![literal("%s"), Word::Expanded(vec!["fallback".into()])]
            ),
            prefix("grep", vec![literal("data")]),
        ]
    );
    assert_eq!(analysis.redirections[0].kind, RedirectionKind::Write);
    assert_eq!(analysis.redirections[0].target, literal("out"));
    let nested = text(r#"printf "$(printf '%s' hidden)""#);
    assert_eq!(
        nested.commands[0],
        Command::Unresolved {
            words: vec![literal("printf"), literal("%s"), literal("hidden")],
            reason: Unresolved::Substitution,
        }
    );
    assert_eq!(
        nested.commands[1],
        prefix("printf", vec![Word::Expanded(vec![])])
    );
    assert!(matches!(
        classify("printf ${REVIEW_UNSET:-'literal fallback'}"),
        Ok(Classified::Text(_))
    ));
}
