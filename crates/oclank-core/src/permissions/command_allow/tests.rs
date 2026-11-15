//! Rules apply only to snapshot declarations and complete independently prepared path facts.

use super::*;
use crate::permissions::{
    CommandDecision, CommandRules, FloorPathFacts, LiteralProjection, RootTargets,
    SecretExclusions, SecretPattern, SourceEnvelope, SourceKind, SpellingRole, builtin_policy,
    candidate_words, command_decision,
};
use crate::record::{PermissionMode, SandboxKind, SandboxState};

fn rules(text: &str) -> (Policy, CommandRules) {
    let redactor = Redactor::new();
    let projected = SourceEnvelope::parse(SourceKind::Global, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(if literal.as_str() == "/missing" {
                LiteralProjection::Absent
            } else {
                LiteralProjection::Present(literal.as_str().to_owned())
            })
        })
        .unwrap();
    let mut policy = builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    );
    policy.rules = projected.rules.clone();
    policy.protected_paths = projected.protected_paths.clone();
    policy.secret_exclusions = projected.secret_exclusions.clone();
    (
        policy,
        CommandRules::from_sources(Some(&projected), None, None).unwrap(),
    )
}

fn declaration(effect: &str, options: &str, paths: &str) -> String {
    format!(
        "version=1\n[[rule]]\nname='selected'\nexecutable='/native'\neffect='{effect}'\noptions={{allow={options},deny=[]}}\npositionals={{max=3,paths='{paths}'}}"
    )
}

fn spelling(parts: &[&str]) -> Spelling {
    Spelling::new(
        parts.iter().map(|part| part.as_bytes().to_vec()).collect(),
        SpellingRole::Traversed,
    )
    .unwrap()
}

struct Paths {
    relative: [Spelling; 2],
    absolute: [Spelling; 2],
    data: [Spelling; 2],
}
impl Paths {
    fn new(parts: &[&str]) -> Self {
        let absolute = std::iter::once("work")
            .chain(parts.iter().copied())
            .collect::<Vec<_>>();
        Self {
            relative: [spelling(parts), spelling(parts)],
            absolute: [spelling(&absolute), spelling(&absolute)],
            data: [spelling(&["data"]), spelling(&["canonical-data"])],
        }
    }
    fn path(&self, inside: bool, outside_git: bool) -> CommandPath<'_> {
        CommandPath {
            spellings: std::array::from_fn(|index| CommandSpelling {
                in_worktree: inside,
                restriction_spelling: if inside {
                    &self.relative[index]
                } else {
                    &self.absolute[index]
                },
                absolute_spelling: &self.absolute[index],
            }),
            worktree: inside.then_some([&self.relative[0], &self.relative[1]]),
            outside_git,
        }
    }
    fn view<'a>(
        &'a self,
        words: &'a [String],
        facts: &'a [CommandArgumentFact<'a>],
    ) -> CommandView<'a> {
        CommandView {
            values: &[],
            spellings: &[],
            data_roots: [&self.data[0], &self.data[1]],
            names: ["native"; 3],
            canonical: "/native",
            worktree_components: None,
            words,
            arguments: facts,
            floor_paths: FloorPathFacts {
                root_targets: RootTargets::NoRoot,
                output_outside_git: None,
            },
        }
    }
}

fn words(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}
fn comparisons(words: &[String]) -> Vec<String> {
    words
        .iter()
        .flat_map(|word| candidate_words(word))
        .map(std::borrow::Cow::into_owned)
        .collect()
}

#[test]
fn value_matching_preserves_literals_consumption_terminators_and_repeated_occurrences() {
    let (policy, commands) = rules(&declaration(
        "read",
        "['-v','-n=5','--color=never','--']",
        "none",
    ));
    let paths = Paths::new(&["future"]);
    for (args, expected) in [
        (vec!["-v", "-n5", "--color", "never"], true),
        (vec!["-n=5"], false),
        (vec!["--color=always"], false),
        (vec!["-n5", "-n6"], false),
        (vec!["-vn5"], false),
        (vec!["--color", "--"], false),
        (vec!["--", "-literal"], true),
        (vec!["--unknown"], false),
        (vec!["one", "two", "three", "four"], false),
    ] {
        let words = words(&args);
        let candidates = comparisons(&words);
        let facts = candidates
            .iter()
            .map(|value| CommandArgumentFact {
                value,
                kind: CommandArgumentKind::BareMissing(paths.path(true, true)),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            first_command_allow(
                &Redactor::new(),
                &policy,
                &policy,
                paths.view(&words, &facts),
                commands.allows()
            )
            .unwrap()
            .is_some(),
            expected,
            "{args:?}"
        );
    }
}

#[test]
fn write_and_execute_paths_require_both_worktree_names_git_safety_and_current_protection_union() {
    let paths = Paths::new(&["kept", "file"]);
    let words = words(&["target"]);
    for effect in ["read", "write", "execute"] {
        let (snapshot, commands) = rules(&declaration(effect, "[]", "worktree"));
        for (inside, git, protected_snapshot, protected_live, expected) in [
            (true, true, false, false, true),
            (false, true, false, false, false),
            (true, false, false, false, effect == "read"),
            (true, true, true, false, effect == "read"),
            (true, true, false, true, effect == "read"),
        ] {
            let mut snapshot = snapshot.clone();
            let mut live = snapshot.clone();
            if protected_snapshot {
                snapshot.protected_paths.push("kept/**".into());
            }
            if protected_live {
                live.protected_paths.push("kept/**".into());
            }
            let facts = [CommandArgumentFact {
                value: "target",
                kind: CommandArgumentKind::Path(paths.path(inside, git)),
            }];
            assert_eq!(
                first_command_allow(
                    &Redactor::new(),
                    &snapshot,
                    &live,
                    paths.view(&words, &facts),
                    commands.allows()
                )
                .unwrap()
                .is_some(),
                expected
            );
        }
    }
}

#[test]
fn explicit_path_classification_survives_an_unconstrained_alternative_without_creating_global_denies()
 {
    let paths = Paths::new(&["newsecret"]);
    let words = words(&["--out", "newsecret"]);
    let (mut policy, commands) = rules(&declaration("write", "['--out=*','--out=path']", "none"));
    policy.secret_exclusions = Some(SecretExclusions::new(["newsecret"
        .parse::<SecretPattern>()
        .unwrap()]));
    let facts = [CommandArgumentFact {
        value: "newsecret",
        kind: CommandArgumentKind::BareMissing(paths.path(true, true)),
    }];
    let view = paths.view(&words, &facts);
    assert_eq!(
        command_decision(&Redactor::new(), &policy, &policy, view, &[]).unwrap(),
        CommandDecision::Ask(None)
    );
    assert!(
        first_command_allow(&Redactor::new(), &policy, &policy, view, commands.allows())
            .unwrap()
            .is_none()
    );
    policy.secret_exclusions = None;
    policy.protected_paths.push("newsecret".into());
    assert!(
        first_command_allow(&Redactor::new(), &policy, &policy, view, commands.allows())
            .unwrap()
            .is_none()
    );
    policy.protected_paths.clear();
    assert!(
        first_command_allow(&Redactor::new(), &policy, &policy, view, commands.allows())
            .unwrap()
            .is_some()
    );
}

#[test]
fn missing_explicit_paths_need_nonempty_known_destinations_and_unavailable_facts_never_allow() {
    let paths = Paths::new(&["future"]);
    let words = words(&["--out", "future"]);
    let (policy, commands) = rules(&declaration("read", "['--out=path:declared']", "none"));
    for (kind, expected) in [
        (CommandArgumentKind::Empty, false),
        (CommandArgumentKind::Unavailable, false),
        (
            CommandArgumentKind::BareMissing(paths.path(true, true)),
            true,
        ),
        (CommandArgumentKind::Path(paths.path(false, true)), false),
    ] {
        let facts = [CommandArgumentFact {
            value: "future",
            kind,
        }];
        assert_eq!(
            first_command_allow(
                &Redactor::new(),
                &policy,
                &policy,
                paths.view(&words, &facts),
                commands.allows()
            )
            .unwrap()
            .is_some(),
            expected
        );
    }
    assert!(
        first_command_allow(
            &Redactor::new(),
            &policy,
            &policy,
            paths.view(&words, &[]),
            commands.allows()
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn inactive_rows_keep_indices_and_in_worktree_executables_require_execute_patterns() {
    let (policy, commands) = rules(
        "version=1\n[[rule]]\nname='inactive'\nexecutable='/missing'\neffect='read'\n[[rule]]\nname='native'\nexecutable='/native'\neffect='read'\n[[rule]]\nname='worktree'\nexecutable='./bin/**'\neffect='execute'",
    );
    let paths = Paths::new(&["future"]);
    let view = paths.view(&[], &[]);
    assert_eq!(
        first_command_allow(&Redactor::new(), &policy, &policy, view, commands.allows())
            .unwrap()
            .unwrap()
            .index,
        1
    );
    let inside = CommandView {
        worktree_components: Some(&[b"bin", b"tool"]),
        ..view
    };
    assert_eq!(
        first_command_allow(
            &Redactor::new(),
            &policy,
            &policy,
            inside,
            commands.allows()
        )
        .unwrap()
        .unwrap()
        .index,
        2
    );
    let mismatch = CommandView {
        worktree_components: Some(&[b"other"]),
        ..view
    };
    assert!(
        first_command_allow(
            &Redactor::new(),
            &policy,
            &policy,
            mismatch,
            commands.allows()
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn selected_path_recheck_observes_only_snapshot_and_latest_live_patterns() {
    let paths = Paths::new(&["kept"]);
    let words = words(&["target"]);
    let (snapshot, commands) = rules(&declaration("write", "[]", "worktree"));
    let facts = [CommandArgumentFact {
        value: "target",
        kind: CommandArgumentKind::Path(paths.path(true, true)),
    }];
    let command = paths.view(&words, &facts);
    let rule = &commands.allows()[0];
    let mut live = snapshot.clone();
    live.protected_paths.push("kept/file".into());
    assert!(!command_allow_paths(&Redactor::new(), &snapshot, &live, command, rule).unwrap());
    live.protected_paths.clear();
    assert!(command_allow_paths(&Redactor::new(), &snapshot, &live, command, rule).unwrap());
    let snapshot = Policy {
        protected_paths: vec!["kept/file".into()],
        ..snapshot
    };
    assert!(!command_allow_paths(&Redactor::new(), &snapshot, &live, command, rule).unwrap());
}

#[test]
fn read_any_alternative_cannot_erase_explicit_worktree_path_containment() {
    let (mut policy, commands) = rules(&declaration(
        "read",
        "['--file=*','--file=path:worktree']",
        "none",
    ));
    policy.protected_paths.push("kept/**".into());
    let paths = Paths::new(&["kept", "file"]);
    let words = words(&["--file=held"]);
    for (inside, expected) in [(false, false), (true, true)] {
        for kind in [
            CommandArgumentKind::Path(paths.path(inside, false)),
            CommandArgumentKind::BareMissing(paths.path(inside, false)),
        ] {
            let facts = [CommandArgumentFact {
                value: "held",
                kind,
            }];
            let command = paths.view(&words, &facts);
            assert_eq!(
                first_command_allow(
                    &Redactor::new(),
                    &policy,
                    &policy,
                    command,
                    commands.allows()
                )
                .unwrap()
                .is_some(),
                expected
            );
            assert_eq!(
                command_allow_paths(
                    &Redactor::new(),
                    &policy,
                    &policy,
                    command,
                    &commands.allows()[0]
                )
                .unwrap(),
                expected
            );
        }
    }
}
