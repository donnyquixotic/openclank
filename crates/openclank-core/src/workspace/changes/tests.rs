use std::process::Command;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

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

/// A repository with one commit holding `README.md`, `old.txt` and
/// `same.txt`.
fn repository() -> (Scratch, PathBuf) {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/README.md", "one\n");
    scratch.file("repo/old.txt", "gone\n");
    scratch.file("repo/same.txt", "same\n");
    run(&repo, &["init", "-q", "-b", "main"]);
    run(&repo, &["config", "core.autocrlf", "false"]);
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "first"]);
    (scratch, fs::canonicalize(repo).unwrap())
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(60),
    )
}

fn change(path: &str, status: Status, content: Content) -> Change {
    Change {
        path: path.to_owned(),
        status,
        content,
    }
}

fn shown(compared: &Compared, path: &str) -> Shown {
    let changes = compared.changes(&stop()).unwrap();
    let change = changes.iter().find(|change| change.path == path).unwrap();
    compared.shown(change, &stop()).unwrap()
}

#[test]
fn each_file_is_listed_with_its_counts_and_nothing_is_written_not_even_the_index() {
    let (_scratch, repo) = repository();
    fs::write(repo.join("README.md"), "one\ntwo\nthree\n").unwrap();
    fs::remove_file(repo.join("old.txt")).unwrap();
    fs::write(repo.join("staged.txt"), "a\n").unwrap();
    run(&repo, &["add", "staged.txt"]);
    fs::write(repo.join("new.txt"), "x\ny\nno newline").unwrap();
    fs::write(repo.join("image.bin"), b"\x89PNG\0\0data").unwrap();
    // Unchanged but newer, so Git would refresh the index if it could.
    File::options()
        .write(true)
        .open(repo.join("same.txt"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_hours(1))
        .unwrap();
    let index = fs::read(repo.join(".git/index")).unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    assert_eq!(
        compared.changes(&stop()).unwrap(),
        [
            change(
                "README.md",
                Status::Changed,
                Content::Text {
                    added: 2,
                    removed: 0
                }
            ),
            change("image.bin", Status::New, Content::Binary),
            change(
                "new.txt",
                Status::New,
                Content::Text {
                    added: 3,
                    removed: 0
                }
            ),
            change(
                "old.txt",
                Status::Deleted,
                Content::Text {
                    added: 0,
                    removed: 1
                }
            ),
            change(
                "staged.txt",
                Status::New,
                Content::Text {
                    added: 1,
                    removed: 0
                }
            ),
        ]
    );
    let Shown::Diff { text, cut: false } = shown(&compared, "README.md") else {
        panic!("not a diff");
    };
    assert!(text.ends_with(" one\n+two\n+three\n"), "{text}");
    assert_eq!(
        shown(&compared, "new.txt"),
        Shown::Diff {
            text: "+x\n+y\n+no newline\n".to_owned(),
            cut: false
        }
    );
    assert_eq!(shown(&compared, "image.bin"), Shown::Binary(Some(10)));
    assert!(
        matches!(shown(&compared, "staged.txt"), Shown::Diff { text, .. } if text.ends_with("+a\n"))
    );
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
    let listed = compared.changes(&stop()).unwrap();
    fs::remove_file(repo.join("new.txt")).unwrap();
    let new = listed
        .iter()
        .find(|change| change.path == "new.txt")
        .unwrap();
    assert_eq!(compared.shown(new, &stop()).unwrap(), Shown::Gone);
}

#[test]
fn before_the_first_commit_every_file_is_new() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/a.txt", "a\n");
    run(&repo, &["init", "-q"]);
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    assert_eq!(
        compared.changes(&stop()).unwrap(),
        [change(
            "a.txt",
            Status::New,
            Content::Text {
                added: 1,
                removed: 0
            }
        )]
    );
}

#[test]
fn a_large_new_file_is_read_up_to_its_limit_and_a_long_one_is_read_whole() {
    let (_scratch, repo) = repository();
    let lines = (1..=3000).fold(String::new(), |lines, n| lines + &format!("line {n}\n"));
    fs::write(repo.join("long.txt"), lines).unwrap();
    fs::write(repo.join("huge.txt"), "a\n".repeat(MAX_SHOWN / 2 + 1)).unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    let Shown::Diff { text, cut: false } = shown(&compared, "long.txt") else {
        panic!("not whole");
    };
    assert!(text.contains("\n+line 1500\n"));
    let size = MAX_SHOWN as u64 + 2;
    assert!(compared.changes(&stop()).unwrap().contains(&change(
        "huge.txt",
        Status::New,
        Content::Large(size)
    )));
    let mut binary = vec![0_u8; 16];
    binary.resize(MAX_SHOWN + 16, b'a');
    fs::write(repo.join("huge.bin"), binary).unwrap();
    assert_eq!(
        shown(&compared, "huge.bin"),
        Shown::Binary(Some(MAX_SHOWN as u64 + 16))
    );
    let Shown::Diff { text, cut: true } = shown(&compared, "huge.txt") else {
        panic!("not cut");
    };
    // Its first 8 MB, each of whose lines is marked added.
    assert_eq!(text.lines().count(), MAX_SHOWN / 2);
}

#[test]
fn a_tracked_diff_over_the_limit_keeps_its_counts_and_is_cut() {
    let (_scratch, repo) = repository();
    fs::write(repo.join("README.md"), "b\n".repeat(MAX_SHOWN / 2 + 1)).unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    assert_eq!(
        compared.changes(&stop()).unwrap()[0].content,
        Content::Text {
            added: MAX_SHOWN as u64 / 2 + 1,
            removed: 1
        }
    );
    let Shown::Diff { text, cut: true } = shown(&compared, "README.md") else {
        panic!("not cut");
    };
    assert_eq!(text.len(), MAX_SHOWN);
}

#[test]
fn a_submodule_shows_its_commits_and_no_filter_it_sets_runs() {
    let (scratch, repo) = repository();
    let sub = repo.join("sub");
    fs::create_dir(&sub).unwrap();
    run(&sub, &["init", "-q", "-b", "main"]);
    fs::write(sub.join(".gitattributes"), "* filter=x\n").unwrap();
    fs::write(sub.join("file"), "a\n").unwrap();
    run(&sub, &["add", "-A"]);
    run(&sub, &["commit", "-q", "-m", "one"]);
    let head = |dir: &Path| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        text(&out.stdout).trim().to_owned()
    };
    let old = head(&sub);
    let gitlink = format!("160000,{old},sub");
    run(&repo, &["update-index", "--add", "--cacheinfo", &gitlink]);
    run(&repo, &["commit", "-q", "-m", "submodule"]);
    run(&sub, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let new = head(&sub);
    // What a sandboxed command can set in the submodule's own `.git`.
    let ran = scratch.join("filtered");
    let command = format!("touch {}; cat", ran.display());
    run(&sub, &["config", "filter.x.clean", &command]);
    fs::write(sub.join("file"), "b\n").unwrap();
    let nested = repo.join("inner");
    fs::create_dir(&nested).unwrap();
    run(&nested, &["init", "-q"]);
    fs::write(nested.join("file"), "c\n").unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    assert_eq!(
        compared.changes(&stop()).unwrap(),
        [
            change("inner", Status::New, Content::Repository),
            change("sub", Status::Changed, Content::Submodule),
        ]
    );
    let Shown::Diff { text, .. } = shown(&compared, "sub") else {
        panic!("no commits");
    };
    assert!(
        text.ends_with(&format!(
            "-Subproject commit {old}\n+Subproject commit {new}\n"
        )),
        "{text}"
    );
    assert!(!ran.exists());
}

#[test]
fn no_file_monitor_external_diff_or_text_conversion_runs() {
    let (scratch, repo) = repository();
    let ran = scratch.join("ran");
    let script = scratch.join("program.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let program = script.display().to_string();
    run(&repo, &["config", "core.fsmonitor", &program]);
    run(&repo, &["config", "diff.external", &program]);
    run(&repo, &["config", "diff.x.textconv", &program]);
    fs::write(repo.join(".gitattributes"), "* diff=x\n").unwrap();
    fs::write(repo.join("README.md"), "two\n").unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    assert!(
        matches!(shown(&compared, "README.md"), Shown::Diff { text, .. } if text.contains("+two\n"))
    );
    assert!(!ran.exists());
}

#[test]
fn a_fired_stop_ends_the_reading() {
    let (_scratch, repo) = repository();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = Stop::new(cancel, Instant::now() + Duration::from_secs(60));
    assert!(compared.changes(&stopped).is_err());
}

#[test]
fn outside_a_repository_there_is_nothing_to_compare() {
    let scratch = Scratch::new();
    assert_eq!(Compared::last_commit(&scratch).unwrap(), None);
}

#[test]
fn a_cut_keeps_whole_lines_so_no_key_crossing_the_limit_is_split() {
    let (_scratch, repo) = repository();
    let key = "canary-9f8e7d6c5b4a";
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    // What comes before the first added line of a three-line diff.
    fs::write(repo.join("README.md"), "x\nk\nm\n").unwrap();
    let Shown::Diff { text: probe, .. } = shown(&compared, "README.md") else {
        panic!("not a diff");
    };
    let before = probe.len() - "+x\n+k\n+m\n".len();
    // Each key starts 5 bytes before the limit: in the diff after its
    // header and line marks, and in the new file as it is.
    for (path, offset) in [("README.md", before + 2), ("new.txt", 1)] {
        let filler = "x".repeat(MAX_SHOWN - 5 - offset);
        fs::write(repo.join(path), format!("{filler}\n{key}\nmore\n")).unwrap();
        let Shown::Diff { text, cut: true } = shown(&compared, path) else {
            panic!("{path} not cut");
        };
        assert!(!text.contains("canary"), "{path}");
        assert!(text.ends_with(&format!("{filler}\n")), "{path}");
    }
}

#[test]
fn a_stop_ends_the_reading_while_a_filter_still_runs() {
    let (scratch, repo) = repository();
    let started = scratch.join("started");
    let filter = format!("touch '{}'; sleep 20; cat", started.display());
    run(&repo, &["config", "filter.slow.clean", &filter]);
    fs::write(repo.join(".gitattributes"), "README.md filter=slow\n").unwrap();
    fs::write(repo.join("README.md"), "two\n").unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    let cancel = CancellationToken::new();
    let stopping = cancel.clone();
    // Stopped once the filter runs, holding Git's output open.
    let stopper = thread::spawn(move || {
        let waited = Instant::now();
        while !started.exists() && waited.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        stopping.cancel();
        started.exists()
    });
    let stop = Stop::new(cancel, Instant::now() + Duration::from_secs(60));
    let reading = Instant::now();
    assert!(compared.changes(&stop).is_err());
    assert!(stopper.join().unwrap(), "the filter ran");
    assert!(reading.elapsed() < Duration::from_secs(15));
}

#[cfg(unix)]
#[test]
fn a_tracked_link_replaced_or_deleted_shows_as_git_compares_it() {
    use std::os::unix::fs::symlink;
    let (_scratch, repo) = repository();
    symlink("README.md", repo.join("kept")).unwrap();
    symlink("README.md", repo.join("gone")).unwrap();
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "links"]);
    fs::remove_file(repo.join("kept")).unwrap();
    fs::write(repo.join("kept"), "a file now\n").unwrap();
    fs::remove_file(repo.join("gone")).unwrap();
    symlink("/etc/hostname", repo.join("fresh")).unwrap();
    let compared = Compared::last_commit(&repo).unwrap().unwrap();
    let changes = compared.changes(&stop()).unwrap();
    for change in &changes {
        assert!(compared.shown(change, &stop()).is_ok(), "{change:?}");
    }
    assert!(
        matches!(shown(&compared, "gone"), Shown::Diff { text, .. } if text.ends_with("-README.md\n\\ No newline at end of file\n"))
    );
    assert_eq!(
        shown(&compared, "fresh"),
        Shown::Link("/etc/hostname".to_owned())
    );
}

#[test]
fn a_writers_checkout_shows_its_commits_and_its_uncommitted_work() {
    let (_scratch, repo) = repository();
    let tree = Worktree::make(&repo, "worker-1-3f9a").unwrap().unwrap();
    fs::write(tree.path.join("committed.txt"), "c\n").unwrap();
    run(&tree.path, &["add", "-A"]);
    run(&tree.path, &["commit", "-q", "-m", "work"]);
    fs::write(tree.path.join("README.md"), "one\nand more\n").unwrap();
    fs::write(tree.path.join("loose.txt"), "l\n").unwrap();
    let index = fs::read(repo.join(".git/index")).unwrap();
    let compared = Compared::checkout(&tree);
    let paths: Vec<String> = compared
        .changes(&stop())
        .unwrap()
        .into_iter()
        .map(|change| change.path)
        .collect();
    assert_eq!(paths, ["README.md", "committed.txt", "loose.txt"]);
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
    assert_eq!(
        Compared::last_commit(&repo)
            .unwrap()
            .unwrap()
            .changes(&stop())
            .unwrap(),
        []
    );
}
