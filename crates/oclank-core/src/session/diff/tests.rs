//! The script `/diff` runs, run by `sh` in scratch repositories that read
//! no Git configuration of yours. It is plain POSIX shell, as `/bin/sh`
//! runs it when there is no bash.

use std::path::Path;
use std::process::Command;

use super::DIFF_SCRIPT;
use crate::scratch::Scratch;

/// Runs `args` as Git in `dir`, or the script when `args` is empty, and
/// returns what it printed.
fn run(dir: &Path, args: &[&str]) -> String {
    let mut command = if args.is_empty() {
        let mut sh = Command::new("sh");
        sh.args(["-c", DIFF_SCRIPT]);
        sh
    } else {
        let mut git = Command::new("git");
        git.args(args);
        git
    };
    let output = command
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
    let shown = run(&repo.join("src"), &[]);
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
    let shown = run(&repo, &[]);
    assert!(shown.contains("b/src/kept.rs\n"), "{shown}");
    assert!(shown.contains("+old\n"), "{shown}");
    assert!(shown.contains("b/.gitignore\n"), "{shown}");
    assert!(!shown.contains("fatal"), "{shown}");
}

#[test]
fn outside_a_repository_git_says_so() {
    let scratch = Scratch::new();
    let shown = run(&scratch, &[]);
    assert!(shown.contains("not a git repository"), "{shown}");
}
