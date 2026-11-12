use super::*;

mod property;

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn matched(words: &[&str], subcommands: &[&str], any_arg: Option<&[&str]>) -> bool {
    let selector = CommandSelector::compile("/usr/bin/tool").unwrap();
    let any_arg = any_arg.map(strings);
    user_deny_matches(
        Some(&selector),
        &strings(subcommands),
        any_arg.as_deref(),
        "/usr/bin/tool",
        None,
        &strings(words),
    )
    .unwrap()
}

#[test]
fn literals_use_current_canonical_projection_and_inactivity() {
    let selector = CommandSelector::compile("/work/tool").unwrap();
    for (active, canonical, inside, expected) in [
        (true, "/work/tool", true, true),
        (true, "/work/tool", false, true),
        (true, "/alias/tool", true, false),
        (false, "/work/tool", true, false),
    ] {
        assert_eq!(
            user_deny_matches(
                active.then_some(&selector),
                &[],
                None,
                canonical,
                inside.then_some(&[b"tool".as_slice()][..]),
                &[],
            )
            .unwrap(),
            expected
        );
    }
}

#[test]
fn worktree_patterns_match_the_whole_inside_target_and_propagate_errors() {
    let selector = CommandSelector::compile("./bin/*").unwrap();
    for (components, expected) in [
        (vec![b"bin".as_slice(), b"tool".as_slice()], true),
        (vec![b"bin".as_slice()], false),
        (
            vec![b"bin".as_slice(), b"tool".as_slice(), b"child".as_slice()],
            false,
        ),
        (vec![b"other".as_slice(), b"tool".as_slice()], false),
    ] {
        assert_eq!(
            user_deny_matches(
                Some(&selector),
                &[],
                None,
                "/work/bin/tool",
                Some(&components),
                &[]
            )
            .unwrap(),
            expected
        );
    }
    assert!(
        !user_deny_matches(Some(&selector), &[], None, "/outside/bin/tool", None, &[]).unwrap()
    );
    assert!(matches!(
        user_deny_matches(
            Some(&selector),
            &[],
            None,
            "/work/bin/tool",
            Some(&[b"..".as_slice()]),
            &[]
        ),
        Err(WorktreeCommandPatternError::Candidate)
    ));
}

#[test]
fn subcommands_use_any_original_word_including_values_options_and_after_terminator() {
    for (words, subcommands, expected) in [
        (vec!["--unknown"], vec![], true),
        (vec![], vec![], true),
        (vec![], vec!["*"], false),
        (vec!["--unknown"], vec!["*"], true),
        (vec!["--label", "push", "status"], vec!["push"], true),
        (vec!["--label", "push", "status"], vec!["status"], true),
        (vec!["--", "push"], vec!["push"], true),
        (vec!["--force=value"], vec!["--force=value"], true),
        (vec!["--force=value"], vec!["--force"], false),
        (vec!["--label", "push"], vec!["reset"], false),
        (vec!["foo"], vec!["foo*"], false),
        (vec!["foo*"], vec!["foo*"], true),
    ] {
        assert_eq!(
            matched(&words, &subcommands, None),
            expected,
            "{words:?} {subcommands:?}"
        );
    }
}

#[test]
fn any_arg_uses_conservative_candidates_and_literal_membership() {
    assert!(matched(&["--unknown"], &[], None));
    assert!(!matched(&[], &[], Some(&[""])));
    for (word, entry, expected) in [
        ("-vf", "-f", true),
        ("-n5", "5", true),
        ("-n=5", "=5", true),
        ("--prune=now", "--prune", true),
        ("--prune=now", "now", true),
        ("a=b=c", "b=c", true),
        ("a=b=c", "c", false),
        ("--empty=", "", true),
        ("", "", true),
        ("word", "*", false),
        ("*", "*", true),
        ("-é文", "-文", true),
        ("--safe", "--force", false),
    ] {
        assert_eq!(
            matched(&[word], &[], Some(&[entry])),
            expected,
            "{word} {entry}"
        );
    }
    assert!(matched(&["--", "-vf"], &[], Some(&["-f"])));
    assert!(matched(&["--", "--x=y"], &[], Some(&["--x"])));
}
