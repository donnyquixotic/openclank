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

/// Leaves `count` hooks folders in `temp`, as an earlier process with this
/// one's id could, each with a hook in it.
fn leave_hooks(temp: &Path, count: usize) {
    for number in 0..count {
        let left = temp.join(format!("openclank-no-hooks-{}-{number}", process::id()));
        fs::create_dir(&left).unwrap();
        fs::write(left.join("pre-commit"), "").unwrap();
    }
}

#[test]
fn a_hooks_folder_left_by_an_earlier_process_is_passed_over_and_kept() {
    let temp = Scratch::new();
    leave_hooks(&temp, 2);
    let hooks = NoHooks::made(&temp, &AtomicU64::new(0)).unwrap();
    assert_eq!(fs::read_dir(&hooks.0).unwrap().count(), 0);
    drop(hooks);
    let left = fs::read_dir(&*temp).unwrap();
    assert!(
        left.map(|left| left.unwrap().path().join("pre-commit"))
            .all(|hook| hook.exists())
    );
}

#[test]
fn no_hooks_folder_is_used_when_every_name_tried_is_taken() {
    let temp = Scratch::new();
    leave_hooks(&temp, NAMES);
    let failed = NoHooks::made(&temp, &AtomicU64::new(0)).map(|hooks| hooks.0.clone());
    assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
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
