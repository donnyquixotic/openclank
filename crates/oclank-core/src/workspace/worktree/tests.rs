use std::process::Command;

use super::*;
use crate::scratch::Scratch;

/// Runs `git` in `dir` as a test sets a repository up, with an identity.
fn run(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        // Nothing of yours, such as signing or hooks, runs for a fixture.
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A repository with one commit holding `README.md` and `.gitignore`.
fn repository() -> (Scratch, PathBuf) {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/README.md", "one\n");
    scratch.file("repo/.gitignore", ".env\ntarget/\n");
    run(&repo, &["init", "-q", "-b", "main"]);
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "first"]);
    (scratch, fs::canonicalize(repo).unwrap())
}

#[test]
fn a_worktree_starts_from_the_current_commit_on_its_branch_without_uncommitted_work() {
    let (_scratch, repo) = repository();
    fs::write(repo.join("README.md"), "changed, not committed\n").unwrap();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    assert_eq!(tree.path, repo.join(".oclank/worktrees/worker-1-3f9a"));
    assert_eq!(tree.branch, "oclank/worker-1-3f9a");
    assert_eq!(
        fs::read_to_string(tree.path.join("README.md")).unwrap(),
        "one\n"
    );
    assert_eq!(tree.changed().unwrap(), Vec::<String>::new());
    // The folder ignores itself, so the repository's status stays as it was.
    let status = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert_eq!(text(&status.stdout), " M README.md\n");
}

#[test]
fn a_repository_without_a_commit_has_no_worktree() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "-q"]);
    assert_eq!(Worktree::make(&repo, "worker-1-3f9a").unwrap(), None);
}

#[test]
fn worktreeinclude_copies_the_ignored_files_it_names_and_never_a_tracked_one() {
    let (_scratch, repo) = repository();
    fs::write(repo.join(".env"), "TOKEN=local\n").unwrap();
    fs::write(repo.join(".worktreeinclude"), ".env\nREADME.md\n").unwrap();
    // A tracked file, changed but not committed: the worktree keeps the
    // committed text, not a copy.
    fs::write(repo.join("README.md"), "mine\n").unwrap();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(tree.path.join(".env")).unwrap(),
        "TOKEN=local\n"
    );
    assert_eq!(
        fs::read_to_string(tree.path.join("README.md")).unwrap(),
        "one\n"
    );
    // A copy is ignored there too, so it isn't a change of the writer's.
    assert_eq!(tree.changed().unwrap(), Vec::<String>::new());
}

#[test]
fn no_hook_of_the_repository_runs_when_a_worktree_is_made() {
    let (_scratch, repo) = repository();
    let hook = repo.join(".git/hooks/post-checkout");
    fs::write(
        &hook,
        "#!/bin/sh\necho ran > \"$(git rev-parse --show-toplevel)/hooked\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    assert!(!tree.path.join("hooked").exists());
    assert!(!repo.join("hooked").exists());
}

#[test]
fn changes_are_its_commits_and_uncommitted_work_and_removing_takes_the_branch_too() {
    let (_scratch, repo) = repository();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::write(tree.path.join("committed.txt"), "c\n").unwrap();
    run(&tree.path, &["add", "committed.txt"]);
    run(&tree.path, &["commit", "-q", "-m", "work"]);
    fs::write(tree.path.join("README.md"), "edited\n").unwrap();
    fs::write(tree.path.join("new.txt"), "n\n").unwrap();
    assert_eq!(
        tree.changed().unwrap(),
        ["README.md", "committed.txt", "new.txt"]
    );
    tree.remove().unwrap();
    assert!(!tree.path.exists());
    let branches = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["branch", "--list", "oclank/*"])
        .output()
        .unwrap();
    assert_eq!(text(&branches.stdout), "");
}

#[test]
fn a_content_filter_the_repository_configures_doesnt_run() {
    let (scratch, repo) = repository();
    fs::write(repo.join(".gitattributes"), "* filter=x\n").unwrap();
    run(&repo, &["add", ".gitattributes"]);
    run(&repo, &["commit", "-q", "-m", "attributes"]);
    let ran = scratch.join("filtered");
    let smudge = format!("touch {}; cat", ran.display());
    run(&repo, &["config", "filter.x.smudge", &smudge]);
    run(&repo, &["config", "filter.x.clean", &smudge]);
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::write(tree.path.join("README.md"), "edited\n").unwrap();
    assert_eq!(tree.changed().unwrap(), ["README.md"]);
    assert!(!ran.exists());
}

#[test]
fn a_hook_the_repository_puts_in_its_own_oclank_folder_doesnt_run() {
    let (_scratch, repo) = repository();
    let hooks = repo.join(".oclank/worktrees/.hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(
        &hook,
        "#!/bin/sh\ntouch \"$(git rev-parse --show-toplevel)/hooked\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    assert!(!tree.path.join("hooked").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_ignore_file_is_refused_and_what_it_names_is_left_as_it_was() {
    let (_scratch, repo) = repository();
    fs::create_dir_all(repo.join(".oclank/worktrees")).unwrap();
    std::os::unix::fs::symlink("../../README.md", repo.join(".oclank/worktrees/.gitignore"))
        .unwrap();
    let error = Worktree::make(&repo, "worker-1-3f9a").unwrap_err();
    assert!(error.to_string().contains("is a link"), "{error}");
    assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "one\n");
}

#[cfg(unix)]
#[test]
fn a_copy_through_a_link_in_the_checkout_is_refused_and_the_checkout_removed() {
    let (scratch, repo) = repository();
    let outside = scratch.join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink("../outside", repo.join("conf")).unwrap();
    run(&repo, &["add", "conf"]);
    run(&repo, &["commit", "-q", "-m", "link"]);
    // Your folder has a real folder there now, with an ignored file in it.
    fs::remove_file(repo.join("conf")).unwrap();
    fs::create_dir(repo.join("conf")).unwrap();
    fs::write(repo.join("conf/local"), "mine\n").unwrap();
    fs::write(repo.join(".gitignore"), ".env\ntarget/\nconf/local\n").unwrap();
    fs::write(repo.join(".worktreeinclude"), "conf/local\n").unwrap();
    let error = Worktree::make(&repo, "worker-1-3f9a").unwrap_err();
    assert!(error.to_string().contains("is a link"), "{error}");
    assert!(!outside.join("local").exists());
    assert!(!repo.join(".oclank/worktrees/worker-1-3f9a").exists());
}

#[test]
fn a_repository_git_can_t_read_is_an_error_not_a_missing_commit() {
    let (_scratch, repo) = repository();
    run(&repo, &["config", "core.repositoryformatversion", "99"]);
    assert!(Worktree::make(&repo, "worker-1-3f9a").is_err());
}

#[test]
fn a_commit_git_can_t_read_is_an_error_not_a_missing_commit() {
    let (_scratch, repo) = repository();
    let head = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let oid = text(&head.stdout).trim().to_owned();
    fs::remove_file(repo.join(".git/objects").join(&oid[..2]).join(&oid[2..])).unwrap();
    assert!(Worktree::make(&repo, "worker-1-3f9a").is_err());
}

#[test]
fn a_filter_only_the_checkouts_branch_configures_doesnt_run_either() {
    let (scratch, repo) = repository();
    fs::write(repo.join(".gitattributes"), "* filter=x\n").unwrap();
    run(&repo, &["add", ".gitattributes"]);
    run(&repo, &["commit", "-q", "-m", "attributes"]);
    let ran = scratch.join("filtered");
    let included = scratch.join("included");
    let command = format!("touch {}; cat", ran.display());
    fs::write(
        &included,
        format!("[filter \"x\"]\n\tsmudge = {command}\n\tclean = {command}\n"),
    )
    .unwrap();
    run(
        &repo,
        &[
            "config",
            "includeIf.onbranch:oclank/**.path",
            included.to_str().unwrap(),
        ],
    );
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::write(tree.path.join("README.md"), "edited\n").unwrap();
    assert_eq!(tree.changed().unwrap(), ["README.md"]);
    assert!(!ran.exists());
}

#[cfg(unix)]
#[test]
fn a_linked_oclank_folder_is_refused_before_anything_is_made_through_it() {
    let (scratch, repo) = repository();
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, repo.join(".oclank")).unwrap();
    assert!(Worktree::make(&repo, "worker-1-3f9a").is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_checkout_keeps_executable_files_and_links_as_committed() {
    use std::os::unix::fs::PermissionsExt;
    let (_scratch, repo) = repository();
    fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("README.md", repo.join("readme")).unwrap();
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "modes"]);
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    let mode = fs::metadata(tree.path.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
    assert_eq!(
        fs::read_link(tree.path.join("readme")).unwrap(),
        Path::new("README.md")
    );
    assert_eq!(tree.changed().unwrap(), Vec::<String>::new());
}
