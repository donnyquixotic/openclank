//! The scripts `/diff` runs, in scratch repositories that read no Git
//! configuration of yours: the POSIX one by `sh`, as `/bin/sh` runs it when
//! there is no bash, and on Windows the PowerShell one by Windows
//! PowerShell 5.1, which every Windows has.

use std::path::Path;
use std::process::Command;

use super::{DIFF_SCRIPT, DIFF_SCRIPT_POWERSHELL};
use crate::scratch::Scratch;

/// The shells that run a `/diff` script here, each with its script.
fn shells() -> Vec<Command> {
    let mut sh = Command::new("sh");
    sh.args(["-c", DIFF_SCRIPT]);
    let mut shells = vec![sh];
    if cfg!(windows) {
        let mut powershell = Command::new("powershell");
        powershell.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            DIFF_SCRIPT_POWERSHELL,
        ]);
        shells.push(powershell);
    }
    shells
}

/// What each shell's script shows in `dir`.
fn shown(dir: &Path) -> Vec<String> {
    shells()
        .into_iter()
        .map(|mut command| output(command.current_dir(dir)))
        .collect()
}

/// Runs `args` as Git in `dir` and returns what it printed.
fn run(dir: &Path, args: &[&str]) -> String {
    output(Command::new("git").args(args).current_dir(dir))
}

/// Runs `command` without your Git configuration, as a scratch author, and
/// returns what it printed.
fn output(command: &mut Command) -> String {
    let dir = command.get_current_dir().unwrap().to_owned();
    let output = command
        .env("HOME", &dir)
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
    // PowerShell's pipeline may end Git's lines with `\r\n`.
    text.replace("\r\n", "\n")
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
    for shown in shown(&repo.join("src")) {
        assert!(shown.contains("-old\n+new\n"), "{shown}");
        assert!(shown.contains("+staged\n"), "{shown}");
        assert!(shown.contains("b/untracked.rs\n"), "{shown}");
        assert!(shown.contains("+fresh\n"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
    }
}

#[test]
fn before_the_first_commit_everything_shows_as_added() {
    let repo = repository();
    run(&repo, &["add", "src/kept.rs"]);
    for shown in shown(&repo) {
        assert!(shown.contains("b/src/kept.rs\n"), "{shown}");
        assert!(shown.contains("+old\n"), "{shown}");
        assert!(shown.contains("b/.gitignore\n"), "{shown}");
        assert!(!shown.contains("fatal"), "{shown}");
    }
}

#[test]
fn outside_a_repository_git_says_so() {
    let scratch = Scratch::new();
    for shown in shown(&scratch) {
        assert!(shown.contains("not a git repository"), "{shown}");
    }
}
