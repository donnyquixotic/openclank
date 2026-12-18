use std::process::Command;

use super::*;
use crate::scratch::Scratch;

#[test]
fn under_test_git_reads_only_the_configuration_of_the_repository_and_its_command_line() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let status = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(status.success());
    let listed =
        String::from_utf8(git(&repo, ["config", "--list", "--show-scope"]).unwrap()).unwrap();
    assert!(
        listed
            .lines()
            .all(|line| line.starts_with("local\t") || line.starts_with("command\t")),
        "{listed}"
    );
}

#[test]
fn a_resolved_windows_path_is_given_to_git_without_its_prefix() {
    assert_eq!(
        plain(Path::new(r"\\?\C:\work\repo")),
        Path::new(r"C:\work\repo")
    );
    assert_eq!(
        plain(Path::new(r"\\?\UNC\server\share\repo")),
        Path::new(r"\\server\share\repo")
    );
    assert_eq!(plain(Path::new("/work/repo")), Path::new("/work/repo"));
}
