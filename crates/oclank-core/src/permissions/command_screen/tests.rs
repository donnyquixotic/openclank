use super::*;
use crate::permissions::{SecretExclusions, SpellingRole, builtin_policy, file_denial};
use crate::record::{PermissionMode, PolicyDenial, SandboxKind, SandboxState};

pub(in crate::permissions) const KEY: &str = "command-fixture-key";

pub(in crate::permissions) fn policy() -> Policy {
    builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

pub(in crate::permissions) fn spelling(path: &str) -> Spelling {
    Spelling::new(
        path.split('/')
            .filter(|part| !part.is_empty())
            .map(|part| part.as_bytes().to_vec())
            .collect(),
        SpellingRole::Traversed,
    )
    .unwrap()
}

pub(in crate::permissions) fn roots() -> [Spelling; 2] {
    [spelling("data/oclank"), spelling("canonical/oclank")]
}

fn screen_path(
    snapshot: &Policy,
    live: &Policy,
    restriction: &Spelling,
    absolute: &Spelling,
) -> Option<CommandScreenDenial> {
    let roots = roots();
    let mut value = vec![b'/'];
    value.extend(absolute.components().join(&b'/'));
    command_screen(
        &Redactor::new(),
        snapshot,
        live,
        &[b"tool", &value, b"/usr/bin/tool", b"/work"],
        &[CommandSpelling {
            in_worktree: restriction != absolute,
            restriction_spelling: restriction,
            absolute_spelling: absolute,
        }],
        [&roots[0], &roots[1]],
    )
}

#[test]
fn every_complete_value_is_screened_before_any_exclusion_without_text_conversion() {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    let policy = policy();
    let roots = roots();
    let secret = spelling(".env");
    let absolute = spelling("work/.env");
    let paths = [CommandSpelling {
        in_worktree: true,
        restriction_spelling: &secret,
        absolute_spelling: &absolute,
    }];
    for value in [
        KEY.as_bytes(),
        b"--token=command-fixture-key",
        b"/work/cache/command-fixture-key",
        b"\xff/work/command-fixture-key\xfe",
    ] {
        for position in 0..4 {
            let mut values = vec![b"tool".as_slice(), b"/work/.env", b"/usr/bin/tool"];
            values.insert(position, value);
            assert_eq!(
                command_screen(
                    &redactor,
                    &policy,
                    &policy,
                    &values,
                    &paths,
                    [&roots[0], &roots[1]]
                ),
                Some(CommandScreenDenial::Credential)
            );
        }
    }
    assert_eq!(
        command_screen(
            &redactor,
            &policy,
            &policy,
            &[b"command-", b"fixture-key"],
            &[],
            [&roots[0], &roots[1]]
        ),
        None
    );
}

#[test]
fn qualified_coordinates_use_fixed_families_and_both_policy_exclusion_sets() {
    let mut snapshot = policy();
    snapshot.secret_exclusions = Some(SecretExclusions::new(["inside/**".parse().unwrap()]));
    let mut live = policy();
    live.secret_exclusions = Some(SecretExclusions::new(["outside/**".parse().unwrap()]));
    for (restriction, absolute, excluded) in [
        (".env", "work/.env", true),
        ("keys/a.pem", "work/keys/a.pem", true),
        ("outside/.ssh/known", "outside/.ssh/known", true),
        ("inside/file", "work/inside/file", true),
        ("outside/file", "outside/file", true),
        ("else/inside/file", "else/inside/file", true),
        ("safe/file", "inside/work/safe/file", false),
        ("safe/file", "work/safe/file", false),
    ] {
        assert_eq!(
            screen_path(
                &snapshot,
                &live,
                &spelling(restriction),
                &spelling(absolute)
            ),
            excluded.then_some(CommandScreenDenial::SecretExclusion),
            "{restriction} {absolute}"
        );
    }
}

#[test]
fn every_qualified_lexical_or_resolved_entry_is_checked() {
    let policy = policy();
    let roots = roots();
    let safe = spelling("safe");
    let absolute_safe = spelling("work/safe");
    let secret = spelling(".env");
    let absolute_secret = spelling("work/.env");
    let safe = CommandSpelling {
        in_worktree: true,
        restriction_spelling: &safe,
        absolute_spelling: &absolute_safe,
    };
    let secret = CommandSpelling {
        in_worktree: true,
        restriction_spelling: &secret,
        absolute_spelling: &absolute_secret,
    };
    for paths in [[safe, secret], [secret, safe]] {
        assert_eq!(
            command_screen(
                &Redactor::new(),
                &policy,
                &policy,
                &[b"tool", b"safe", b".env", b"/work/safe", b"/work/.env"],
                &paths,
                [&roots[0], &roots[1]]
            ),
            Some(CommandScreenDenial::SecretExclusion)
        );
    }
}

#[test]
fn data_roots_use_absolute_component_boundaries_including_filesystem_root() {
    let policy = policy();
    for (path, excluded) in [
        ("data/oclank", true),
        ("data/oclank/session", true),
        ("canonical/oclank/session", true),
        ("data/oclank-old/session", false),
        ("else/data/oclank", false),
    ] {
        let path = spelling(path);
        assert_eq!(
            screen_path(&policy, &policy, &path, &path),
            excluded.then_some(CommandScreenDenial::SecretExclusion)
        );
    }
    for (restriction, absolute, excluded) in [
        ("oclank/session", "data/oclank/session", true),
        ("data/oclank/session", "public/data/oclank/session", false),
    ] {
        assert_eq!(
            screen_path(
                &policy,
                &policy,
                &spelling(restriction),
                &spelling(absolute)
            ),
            excluded.then_some(CommandScreenDenial::SecretExclusion)
        );
    }
    let root = spelling("");
    let public = spelling("public/file");
    let paths = [CommandSpelling {
        in_worktree: false,
        restriction_spelling: &public,
        absolute_spelling: &public,
    }];
    assert_eq!(
        command_screen(
            &Redactor::new(),
            &policy,
            &policy,
            &[b"/public/file"],
            &paths,
            [&root, &root]
        ),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn roles_and_protected_only_paths_do_not_become_command_denials() {
    let mut policy = policy();
    policy.protected_paths = vec!["protected/**".into()];
    let absolute = spelling("work/protected/file");
    for role in [
        SpellingRole::Traversed,
        SpellingRole::Created,
        SpellingRole::Replaced,
    ] {
        let restriction =
            Spelling::new(vec![b"protected".to_vec(), b"file".to_vec()], role).unwrap();
        assert_eq!(
            file_denial(&policy, &Redactor::new(), &restriction),
            Some(PolicyDenial::ProtectedPath)
        );
        assert_eq!(screen_path(&policy, &policy, &restriction, &absolute), None);
        let secret = Spelling::new(vec![b".env".to_vec()], role).unwrap();
        assert_eq!(
            screen_path(&policy, &policy, &secret, &spelling("work/.env")),
            Some(CommandScreenDenial::SecretExclusion)
        );
    }
    let roots = roots();
    assert_eq!(
        command_screen(
            &Redactor::new(),
            &policy,
            &policy,
            &[b"tool", b"missing.pem"],
            &[],
            [&roots[0], &roots[1]]
        ),
        None
    );
}
