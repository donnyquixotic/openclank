use std::process::{Command, Stdio};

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
    // Checkouts byte for byte, whatever the machine's Git converts.
    run(&repo, &["config", "core.autocrlf", "false"]);
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "first"]);
    (scratch, fs::canonicalize(repo).unwrap())
}

#[test]
fn a_worktree_starts_from_the_current_commit_on_its_branch_without_uncommitted_work() {
    let (_scratch, repo) = repository();
    fs::write(repo.join("README.md"), "changed, not committed\n").unwrap();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    assert_eq!(tree.path, repo.join(".openclank/worktrees/worker-1-3f9a"));
    assert_eq!(tree.branch, "openclank/worker-1-3f9a");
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
fn under_test_git_reads_only_the_configuration_of_the_repository_and_its_command_line() {
    let (_scratch, repo) = repository();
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
        .args(["branch", "--list", "openclank/*"])
        .output()
        .unwrap();
    assert_eq!(text(&branches.stdout), "");
}

#[test]
fn a_hook_the_repository_puts_in_its_own_openclank_folder_doesnt_run() {
    let (_scratch, repo) = repository();
    let hooks = repo.join(".openclank/worktrees/.hooks");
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
    fs::create_dir_all(repo.join(".openclank/worktrees")).unwrap();
    std::os::unix::fs::symlink(
        "../../README.md",
        repo.join(".openclank/worktrees/.gitignore"),
    )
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
    assert!(!repo.join(".openclank/worktrees/worker-1-3f9a").exists());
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

#[cfg(unix)]
#[test]
fn a_linked_openclank_folder_is_refused_before_anything_is_made_through_it() {
    let (scratch, repo) = repository();
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, repo.join(".openclank")).unwrap();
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

/// Runs `git` in `repo` with `input` on its standard input, as a test
/// builds objects: what it prints, trimmed.
fn object(repo: &Path, args: &[&str], input: &[u8]) -> String {
    use std::io::Write as _;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "git {args:?}");
    text(&output.stdout).trim().to_owned()
}

/// Moves `main` to a commit of the tree `entries` lists, as `git mktree`
/// reads them, raw names included.
fn commit_tree(repo: &Path, entries: &[u8]) {
    let tree = object(repo, &["mktree"], entries);
    let commit = object(
        repo,
        &["commit-tree", &tree, "-p", "HEAD", "-m", "odd"],
        b"",
    );
    run(repo, &["update-ref", "refs/heads/main", &commit]);
}

/// A tree entry for `git mktree`: `mode`, a blob of `content`, `name`.
fn entry(repo: &Path, mode: &str, content: &[u8], name: &[u8]) -> Vec<u8> {
    let blob = object(repo, &["hash-object", "-w", "--stdin"], content);
    let mut line = format!("{mode} blob {blob}\t").into_bytes();
    line.extend_from_slice(name);
    line.push(b'\n');
    line
}

#[cfg(unix)]
#[test]
fn a_change_to_only_a_files_executable_bit_is_a_change() {
    use std::os::unix::fs::PermissionsExt;
    let (_scratch, repo) = repository();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::set_permissions(
        tree.path.join("README.md"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(tree.changed().unwrap(), ["README.md"]);
}

#[cfg(unix)]
#[test]
fn a_pipe_in_place_of_a_tracked_file_is_listed_without_waiting_on_it() {
    let (_scratch, repo) = repository();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::remove_file(tree.path.join("README.md")).unwrap();
    let made = Command::new("mkfifo")
        .arg(tree.path.join("README.md"))
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(tree.changed().unwrap(), ["README.md"]);
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_differ_only_in_bytes_that_arent_text_cant_write_outside_the_checkout() {
    let (_scratch, repo) = repository();
    let readme = entry(&repo, "100644", b"inside\n", b"README.md");
    let inner = object(&repo, &["mktree"], &readme);
    let mut entries = entry(&repo, "120000", b"../../..", b"x\xff");
    entries.extend(format!("040000 tree {inner}\t").into_bytes());
    entries.extend_from_slice(b"x\xfe\n");
    entries.extend(entry(&repo, "100644", b"one\n", b"README.md"));
    commit_tree(&repo, &entries);
    // Made or refused, nothing of it lands in your folder.
    let _ = Worktree::make(&repo, "worker-1-3f9a");
    assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "one\n");
    assert!(!repo.join("x\u{fffd}").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn names_that_differ_only_in_case_cant_write_outside_the_checkout() {
    let (_scratch, repo) = repository();
    let readme = entry(&repo, "100644", b"inside\n", b"README.md");
    let inner = object(&repo, &["mktree"], &readme);
    let mut entries = entry(&repo, "120000", b"../../..", b"A");
    entries.extend(format!("040000 tree {inner}\ta\n").into_bytes());
    entries.extend(entry(&repo, "100644", b"one\n", b"README.md"));
    commit_tree(&repo, &entries);
    let _ = Worktree::make(&repo, "worker-1-3f9a");
    assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "one\n");
}

#[test]
fn a_tree_with_a_dot_dot_or_dot_git_entry_is_refused_and_writes_nothing_outside() {
    for name in [b"..".as_slice(), b".git"] {
        let (_scratch, repo) = repository();
        let mut entries = entry(&repo, "100644", b"planted\n", name);
        entries.extend(entry(&repo, "100644", b"one\n", b"README.md"));
        commit_tree(&repo, &entries);
        assert!(Worktree::make(&repo, "worker-1-3f9a").is_err());
        assert!(!repo.join(".openclank/worktrees/worker-1-3f9a").exists());
        assert!(!repo.join(".openclank/planted").exists());
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "one\n");
    }
}

#[test]
fn a_filter_a_command_defines_in_a_nested_repository_it_made_doesnt_run() {
    let (scratch, repo) = repository();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    // What a sandboxed command can make inside the checkout.
    let nested = tree.path.join("sub");
    fs::create_dir(&nested).unwrap();
    run(&nested, &["init", "-q"]);
    fs::write(nested.join(".gitattributes"), "* filter=x\n").unwrap();
    fs::write(nested.join("file"), "a\n").unwrap();
    run(&nested, &["add", "-A"]);
    run(&nested, &["commit", "-q", "-m", "nested"]);
    let ran = scratch.join("filtered");
    let command = format!("touch {}; cat", ran.display());
    run(&nested, &["config", "filter.x.clean", &command]);
    run(&nested, &["config", "filter.x.smudge", &command]);
    fs::write(nested.join("file"), "b\n").unwrap();
    let changed = tree.changed().unwrap();
    assert_eq!(changed, ["sub/"]);
    assert!(!ran.exists());
}

#[test]
fn a_slug_already_in_use_is_refused_and_the_earlier_writers_work_stays() {
    let (_scratch, repo) = repository();
    let first = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::write(first.path.join("saved.txt"), "work\n").unwrap();
    let error = Worktree::make(&repo, "worker-1-3f9a").unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");
    assert_eq!(
        fs::read_to_string(first.path.join("saved.txt")).unwrap(),
        "work\n"
    );
    assert_eq!(first.changed().unwrap(), ["saved.txt"]);
}

#[test]
fn a_branch_already_there_is_refused_and_left_as_it_was() {
    let (_scratch, repo) = repository();
    run(&repo, &["branch", "openclank/worker-1-3f9a"]);
    let error = Worktree::make(&repo, "worker-1-3f9a").unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");
    let branches = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["branch", "--list", "openclank/*"])
        .output()
        .unwrap();
    assert_eq!(text(&branches.stdout), "  openclank/worker-1-3f9a\n");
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
