use super::*;

#[test]
fn command_selector_literals_preserve_original_names_and_literal_component_bytes() {
    for text in [
        "/bin/helper",
        "/opt/tools/missing/suffix",
        "/opt/a b/tool",
        "/opt/$tool:~!;",
        "/opt/é",
        "/opt/e\u{301}",
    ] {
        let selector = LiteralCommandSelector::compile(text).unwrap();
        assert_eq!(selector.as_str(), text);
        let selector = CommandSelector::compile(text).unwrap();
        assert!(matches!(selector, CommandSelector::Literal(_)));
        assert_eq!(selector.as_str(), text);
    }
}

#[test]
fn command_selector_literals_reject_relative_ambiguous_and_expanding_forms() {
    for text in [
        "helper",
        "bin/helper",
        "./helper",
        "~/helper",
        "$PATH/helper",
        "C:/helper",
        "\\\\server\\helper",
    ] {
        assert_eq!(
            LiteralCommandSelector::compile(text),
            Err(CommandSelectorError::Prefix)
        );
    }
    for text in [
        "/",
        "//helper",
        "/opt/",
        "/opt//helper",
        "/.",
        "/..",
        "/opt/./helper",
        "/opt/../helper",
    ] {
        assert_eq!(
            LiteralCommandSelector::compile(text),
            Err(CommandSelectorError::Component)
        );
    }
    for text in [
        "/opt/*",
        "/opt/?",
        "/opt/[ab]",
        "/opt/a]",
        "/opt/{a,b}",
        "/opt/a}",
        "/opt/a\\b",
        "/opt/a\0b",
        "/opt/a\nb",
        "/opt/a\u{7f}b",
        "/opt/a\u{85}b",
    ] {
        assert_eq!(
            LiteralCommandSelector::compile(text),
            Err(CommandSelectorError::Syntax)
        );
    }
}

#[test]
fn command_selector_bounds_cover_the_complete_source_in_both_forms() {
    let literal = format!("/{}", "a".repeat(MAX_COMMAND_SELECTOR_BYTES - 1));
    let worktree = format!("./{}", "a".repeat(MAX_COMMAND_SELECTOR_BYTES - 2));
    assert!(CommandSelector::compile(&literal).is_ok());
    assert!(CommandSelector::compile(&worktree).is_ok());
    assert!(matches!(
        CommandSelector::compile(""),
        Err(CommandSelectorError::Length)
    ));
    assert!(matches!(
        CommandSelector::compile(&format!("{literal}a")),
        Err(CommandSelectorError::Length)
    ));
    assert!(matches!(
        CommandSelector::compile(&format!("{worktree}a")),
        Err(CommandSelectorError::Pattern(
            WorktreeCommandPatternError::Length
        ))
    ));
}

#[test]
fn command_selector_dispatch_keeps_singleton_worktree_patterns_distinct_from_literals() {
    for text in ["./bin/helper", "./bin/*", "./bin/**"] {
        let selector = CommandSelector::compile(text).unwrap();
        assert_eq!(selector.as_str(), text);
        let CommandSelector::Worktree(pattern) = selector else {
            panic!("worktree selector became a literal");
        };
        assert!(pattern.matches(&[b"bin", b"helper"]).unwrap());
    }
    let selector = CommandSelector::compile("./bin/helper").unwrap();
    let CommandSelector::Worktree(pattern) = selector else {
        panic!("singleton pattern became a literal");
    };
    assert!(!pattern.matches(&[b"bin", b"helper", b"child"]).unwrap());
    for text in ["./", "./a/../b", "./~tool", "./$tool", "./a**", "./a\\b"] {
        assert!(matches!(
            CommandSelector::compile(text),
            Err(CommandSelectorError::Pattern(_))
        ));
    }
}

#[test]
fn command_selector_literals_validate_deep_components_iteratively_without_rewriting() {
    let text = format!("/{}helper", "a/".repeat(1_000));
    let selector = LiteralCommandSelector::compile(&text).unwrap();
    assert_eq!(selector.as_str(), text);
    let invalid = format!("/{}../helper", "a/".repeat(1_000));
    assert_eq!(
        LiteralCommandSelector::compile(&invalid),
        Err(CommandSelectorError::Component)
    );
}

#[test]
fn command_selector_errors_do_not_retain_rejected_text_or_error_sources() {
    for text in [
        "canary-password",
        "/canary-password/*",
        "./canary-$password",
    ] {
        let error = CommandSelector::compile(text).unwrap_err();
        for diagnostic in [error.to_string(), format!("{error:?}")] {
            assert!(!diagnostic.contains("canary"));
            assert!(!diagnostic.contains("password"));
        }
        assert!(std::error::Error::source(&error).is_none());
    }
    let error = CommandSelectorError::Pattern(WorktreeCommandPatternError::Storage);
    assert_eq!(format!("{error:?}"), "Pattern(Storage)");
    assert!(std::error::Error::source(&error).is_none());
    assert_eq!(
        error.to_string(),
        "worktree command selector is invalid: worktree command pattern storage is unavailable"
    );
}
