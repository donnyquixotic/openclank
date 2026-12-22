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

/// The name an earlier process with this one's id gave its hooks folder
/// `number`.
fn left(temp: &Path, number: usize) -> PathBuf {
    temp.join(format!("openclank-no-hooks-{}-{number}", process::id()))
}

#[test]
fn a_hooks_folder_left_by_an_earlier_process_is_passed_over_and_kept() {
    let temp = Scratch::new();
    let (empty, holding) = (left(&temp, 0), left(&temp, 1));
    fs::create_dir(&empty).unwrap();
    fs::create_dir(&holding).unwrap();
    fs::write(holding.join("pre-commit"), "").unwrap();
    let hooks = NoHooks::create(&temp, &AtomicU64::new(0)).unwrap();
    assert_eq!(hooks.0, left(&temp, 2));
    assert_eq!(fs::read_dir(&hooks.0).unwrap().count(), 0);
    drop(hooks);
    assert!(empty.is_dir(), "the empty one is kept");
    assert!(holding.join("pre-commit").is_file(), "the hook is kept");
    assert_eq!(fs::read_dir(&*temp).unwrap().count(), 2);
}

#[test]
fn no_hooks_folder_is_used_when_every_name_tried_is_taken() {
    let temp = Scratch::new();
    for number in 0..NAMES_TRIED {
        fs::create_dir(left(&temp, number)).unwrap();
    }
    let failed = NoHooks::create(&temp, &AtomicU64::new(0)).err().unwrap();
    assert_eq!(failed.kind(), io::ErrorKind::AlreadyExists);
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
