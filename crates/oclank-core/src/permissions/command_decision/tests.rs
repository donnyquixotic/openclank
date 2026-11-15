use super::*;
use crate::permissions::command_screen::tests::{KEY, policy, roots, spelling};
use crate::permissions::{RootTargets, SecretExclusions};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_owned()).collect()
}

fn view<'a>(
    words: &'a [String],
    values: &'a [&'a [u8]],
    roots: [&'a Spelling; 2],
    names: [&'a str; 3],
    canonical: &'a str,
) -> CommandView<'a> {
    CommandView {
        values,
        spellings: &[],
        data_roots: roots,
        names,
        canonical,
        worktree_components: None,
        words,
        arguments: &[],
        floor_paths: FloorPathFacts {
            root_targets: RootTargets::RootOrUnavailable,
            output_outside_git: None,
        },
    }
}

fn row<'a>(index: u32, selector: Option<&'a CommandSelector<'a>>) -> CurrentDeny<'a> {
    CurrentDeny {
        index,
        selector,
        subcommands: &[],
        any_arg: None,
    }
}

#[test]
fn real_predicates_short_circuit_a_later_worktree_error_in_contract_order() {
    let mut secret_policy = policy();
    secret_policy.secret_exclusions = Some(SecretExclusions::new(["current/**".parse().unwrap()]));
    let plain = policy();
    let roots = roots();
    let restriction = spelling("current/file");
    let absolute = spelling("work/current/file");
    let paths = [CommandSpelling {
        in_worktree: true,
        restriction_spelling: &restriction,
        absolute_spelling: &absolute,
    }];
    let literal = CommandSelector::compile("/bin/sh").unwrap();
    let other = CommandSelector::compile("/bin/other").unwrap();
    let tripwire = CommandSelector::compile("./**").unwrap();
    let invalid_components = [b"..".as_slice()];
    let rows = [
        row(12, None),
        row(13, Some(&other)),
        row(14, Some(&literal)),
        row(15, Some(&tripwire)),
    ];
    let floor = floor_denial(
        ["git", "git", "sh"],
        &words(&["push", "--force"]),
        FloorPathFacts {
            root_targets: RootTargets::RootOrUnavailable,
            output_outside_git: None,
        },
    )
    .unwrap();
    for (snapshot, live) in [(&secret_policy, &plain), (&plain, &secret_policy)] {
        for (credential, secret, has_floor, expected) in [
            (true, true, true, CommandDecision::Credential),
            (false, true, true, CommandDecision::SecretExclusion),
            (false, false, true, CommandDecision::Floor(floor)),
            (false, false, false, CommandDecision::UserDeny(14)),
        ] {
            let mut redactor = Redactor::new();
            if credential {
                redactor.add_known_value(KEY).unwrap();
            }
            let mut words = words(&["push", "--force", KEY]);
            if secret {
                words.push("current/file".into());
            }
            let names = if has_floor {
                ["git", "git", "sh"]
            } else {
                ["sh"; 3]
            };
            let lookup = format!("/bin/{}", names[1]);
            let mut values = std::iter::once(names[0].as_bytes())
                .chain(words.iter().map(String::as_bytes))
                .chain([lookup.as_bytes(), b"/bin/sh", b"/work"])
                .collect::<Vec<_>>();
            if secret {
                values.push(b"/work/current/file");
            }
            let mut command = view(&words, &values, [&roots[0], &roots[1]], names, "/bin/sh");
            if secret {
                command.spellings = &paths;
            }
            // Invalid components make the real later matcher an error-order tripwire.
            command.worktree_components = Some(&invalid_components);
            assert_eq!(
                command_decision(&redactor, snapshot, live, command, &rows).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn reached_pattern_errors_propagate_without_an_ask_fallback() {
    let policy = policy();
    let roots = roots();
    let words = words(&["status"]);
    let values = [b"tool".as_slice(), b"status", b"/usr/bin/tool", b"/work"];
    let pattern = CommandSelector::compile("./**").unwrap();
    let invalid_components = [b"..".as_slice()];
    let mut command = view(
        &words,
        &values,
        [&roots[0], &roots[1]],
        ["tool"; 3],
        "/usr/bin/tool",
    );
    command.worktree_components = Some(&invalid_components);
    assert!(matches!(
        command_decision(
            &Redactor::new(),
            &policy,
            &policy,
            command,
            &[row(12, Some(&pattern))]
        ),
        Err(WorktreeCommandPatternError::Candidate)
    ));
}

#[test]
fn first_current_index_and_both_no_rule_ask_forms_are_distinct() {
    let policy = policy();
    let roots = roots();
    let words = words(&["status"]);
    for (names, canonical, expected) in [
        (["sh"; 3], "/bin/sh", Some(MandatoryApproval::Shell)),
        (["tool"; 3], "/usr/bin/tool", None),
    ] {
        let values = [
            names[0].as_bytes(),
            b"status",
            canonical.as_bytes(),
            b"/work",
        ];
        let command = view(&words, &values, [&roots[0], &roots[1]], names, canonical);
        let selector = CommandSelector::compile(canonical).unwrap();
        assert_eq!(
            command_decision(
                &Redactor::new(),
                &policy,
                &policy,
                command,
                &[row(12, None)]
            )
            .unwrap(),
            CommandDecision::Ask(expected)
        );
        assert_eq!(
            command_decision(
                &Redactor::new(),
                &policy,
                &policy,
                command,
                &[
                    row(12, None),
                    row(17, Some(&selector)),
                    row(19, Some(&selector))
                ]
            )
            .unwrap(),
            CommandDecision::UserDeny(17)
        );
    }
}
