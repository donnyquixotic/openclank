use std::fs;

use super::*;
use crate::fixture::Scratch;

/// A data directory and a worktree side by side, both empty.
fn roots() -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::created("sources");
    let data = scratch.join("data");
    let worktree = scratch.join("work");
    fs::create_dir(&data).unwrap();
    fs::create_dir(&worktree).unwrap();
    (scratch, data, worktree)
}

fn refused(data: &Path, worktree: &Path) -> bool {
    refuse_unactivated(data, worktree).is_err()
}

#[test]
fn absence_starts() {
    let (scratch, data, worktree) = roots();
    assert!(!refused(&data, &worktree));
    // A first run has no data directory yet.
    assert!(!refused(&scratch.join("not-yet"), &worktree));
    fs::create_dir(data.join("rules")).unwrap();
    fs::write(data.join("rules").join("notes.txt"), "").unwrap();
    fs::create_dir(worktree.join(".oclank")).unwrap();
    fs::write(worktree.join(".oclank").join("other.toml"), "").unwrap();
    assert!(!refused(&data, &worktree));
}

#[test]
fn builtin_policy_refuses_unactivated_sources() {
    for name in ["user.toml", "SHOUT.TOML", ".toml"] {
        let (_scratch, data, worktree) = roots();
        fs::create_dir(data.join("rules")).unwrap();
        fs::write(data.join("rules").join(name), "").unwrap();
        assert!(refused(&data, &worktree), "{name}");
    }

    let (_scratch, data, worktree) = roots();
    fs::write(data.join("rules"), "").unwrap();
    assert!(
        refused(&data, &worktree),
        "a rules namespace that is not a directory"
    );

    let (_scratch, data, worktree) = roots();
    fs::create_dir(worktree.join(".oclank")).unwrap();
    fs::write(worktree.join(".oclank").join("config.toml"), "").unwrap();
    let error = refuse_unactivated(&data, &worktree).unwrap_err();
    assert!(error.to_string().contains("config.toml"), "{error}");

    let (_scratch, data, worktree) = roots();
    fs::write(worktree.join(".oclank"), "").unwrap();
    assert!(
        refused(&data, &worktree),
        "a Project directory that is a file"
    );
}

#[cfg(unix)]
#[test]
fn links_and_unreadable_namespaces_cannot_rule_sources_out() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (scratch, data, worktree) = roots();
    fs::create_dir(scratch.join("elsewhere")).unwrap();
    symlink(scratch.join("elsewhere"), data.join("rules")).unwrap();
    assert!(refused(&data, &worktree), "a linked rules namespace");

    let (scratch, data, worktree) = roots();
    symlink(scratch.join("missing"), data.join("rules")).unwrap();
    assert!(refused(&data, &worktree), "a dangling rules namespace");

    let (scratch, _, worktree) = roots();
    let data = scratch.join("linked-data");
    symlink(scratch.join("missing"), &data).unwrap();
    assert!(refused(&data, &worktree), "a dangling data directory");

    let (scratch, data, worktree) = roots();
    symlink(scratch.join("missing"), worktree.join(".oclank")).unwrap();
    assert!(refused(&data, &worktree), "a dangling Project directory");

    let (scratch, data, worktree) = roots();
    fs::create_dir(worktree.join(".oclank")).unwrap();
    symlink(
        scratch.join("missing"),
        worktree.join(".oclank").join("config.toml"),
    )
    .unwrap();
    assert!(
        refused(&data, &worktree),
        "a dangling Project configuration"
    );

    // A data directory reached through a link to a real directory is fine.
    let (scratch, data, worktree) = roots();
    let linked = scratch.join("linked");
    symlink(&data, &linked).unwrap();
    assert!(!refused(&linked, &worktree));

    let (_scratch, data, worktree) = roots();
    let rules = data.join("rules");
    fs::create_dir(&rules).unwrap();
    fs::set_permissions(&rules, fs::Permissions::from_mode(0o000)).unwrap();
    // A superuser reads it anyway, and then finds it empty.
    let readable = fs::read_dir(&rules).is_ok();
    assert_eq!(refused(&data, &worktree), !readable);
    fs::set_permissions(&rules, fs::Permissions::from_mode(0o700)).unwrap();
}
