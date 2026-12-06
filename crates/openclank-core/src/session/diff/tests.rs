//! What `/diff` shows, in scratch repositories that read no Git
//! configuration of yours.

use std::path::Path;
use std::process::Command;

use tokio_util::sync::CancellationToken;

use super::changes;
use crate::scratch::Scratch;

/// What `/diff` shows in `dir`, or Git's error.
fn shown(dir: &Path) -> String {
    let mut out = Vec::new();
    match changes(dir, &CancellationToken::new(), &mut |bytes| {
        out.extend_from_slice(bytes);
    }) {
        Ok(()) => String::from_utf8(out).unwrap(),
        Err(error) => error.to_string(),
    }
}

/// Runs `args` as Git in `dir`, as a fixture sets a repository up.
pub(crate) fn run(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        // No repository above the scratch directories counts.
        .env(
            "GIT_CEILING_DIRECTORIES",
            std::fs::canonicalize(std::env::temp_dir()).unwrap(),
        )
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8(output.stderr).unwrap());
    text
}

fn repository() -> Scratch {
    let scratch = Scratch::new();
    run(&scratch, &["init", "--quiet"]);
    scratch.file(".gitignore", "ignored.txt\n");
    scratch.file("src/kept.rs", "old\n");
    scratch
}

#[test]
fn shows_changes_against_the_last_commit_and_untracked_files_from_the_top() {
    let repo = repository();
    run(&repo, &["add", "."]);
    run(&repo, &["commit", "--quiet", "-m", "start"]);
    repo.file("src/kept.rs", "new\n");
    repo.file("staged.rs", "staged\n");
    run(&repo, &["add", "staged.rs"]);
    repo.file("untracked.rs", "fresh\n");
    repo.file("ignored.txt", "secret\n");
    let shown = shown(&repo.join("src"));
    assert!(shown.contains("-old\n+new\n"), "{shown}");
    assert!(shown.contains("+staged\n"), "{shown}");
    assert!(shown.contains("b/untracked.rs\n"), "{shown}");
    assert!(shown.contains("+fresh\n"), "{shown}");
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn before_the_first_commit_everything_shows_as_added() {
    let repo = repository();
    run(&repo, &["add", "src/kept.rs"]);
    let shown = shown(&repo);
    assert!(shown.contains("b/src/kept.rs\n"), "{shown}");
    assert!(shown.contains("+old\n"), "{shown}");
    assert!(shown.contains("b/.gitignore\n"), "{shown}");
    assert!(!shown.contains("fatal"), "{shown}");
}

#[test]
fn outside_a_repository_git_says_so() {
    let scratch = Scratch::new();
    let shown = shown(&scratch);
    assert!(shown.contains("not a git repository"), "{shown}");
}
