//! Bringing a writer's work back: `a` applies its checkout's changes to
//! your folder, all of it or none, as a turn `/undo` takes back; `d`
//! discards it; and what's left is named at a quit and a resume.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use super::delegate::{Delegation, delegating};
use super::*;
use crate::frontend::{Command, EventKind};
use crate::record::{Checkout, SessionId};
use crate::session::inbox::Inbound;
use crate::tools::FileTools;

/// Runs `git` in `dir` as a test does, with nothing of yours configured.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Process::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A session over a repository with a commit holding `AGENTS.md` and
/// `kept.txt`, in auto-edit, whose writers answer with `agents`.
fn session(responses: Vec<Vec<Scripted>>, agents: Vec<Vec<Scripted>>) -> Delegation {
    let agents = Arc::new(FakeProvider::new(agents));
    let models = FakeModels {
        models: vec![("agents".to_owned(), agents)],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let d = Delegation::with(
        &[("repo/kept.txt", "one\n")],
        responses,
        PermissionMode::AutoEdit,
        None,
        models,
        roles,
    );
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    d
}

fn writing(id: &str, path: &str, content: &str) -> Vec<Scripted> {
    let args = json!({ "path": path, "content": content }).to_string();
    calls(&[(id, "write", &args)])
}

/// A read of `path`, which a write of a file that exists needs first.
fn reading(id: &str, path: &str) -> Vec<Scripted> {
    let args = json!({ "path": path }).to_string();
    calls(&[(id, "read", &args)])
}

/// The writers' sessions and checkouts, in the order they started.
fn writers(d: &Delegation) -> Vec<(SessionId, Checkout)> {
    d.records()
        .0
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => {
                Some((delegated.child, delegated.checkout.clone()?))
            }
            _ => None,
        })
        .collect()
}

fn errors(d: &Delegation) -> Vec<String> {
    d.records()
        .0
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Error(error) => Some(error.message.clone()),
            _ => None,
        })
        .collect()
}

fn apply(d: &mut Delegation, child: SessionId) {
    d.session
        .handle(Inbound::Command(Command::ApplyAgent(child)), None)
        .unwrap();
    d.session.apply_if_asked().unwrap();
}

/// A session whose one writer wrote `a.txt` and changed `kept.txt`, and
/// has ended.
fn one_writer() -> (Delegation, SessionId, Checkout) {
    let mut d = session(
        vec![delegating("worker", "Change files."), reply("Waiting.")],
        vec![
            reading("r1", "kept.txt"),
            writing("w1", "a.txt", "new\n"),
            writing("w2", "kept.txt", "two\n"),
            reply("Done."),
        ],
    );
    d.say("Change files.");
    d.finish_agents();
    let (child, checkout) = writers(&d).remove(0);
    (d, child, checkout)
}

#[test]
fn a_lands_committed_and_uncommitted_work_uncommitted_and_removes_the_checkout() {
    let (mut d, child, checkout) = one_writer();
    let tree = Path::new(&checkout.path);
    // A commit of the writer's own, beside its uncommitted edits.
    fs::write(tree.join("committed.txt"), "c\n").unwrap();
    git(tree, &["add", "committed.txt"]);
    git(tree, &["commit", "-q", "-m", "theirs"]);
    apply(&mut d, child);
    let repo = d.root.join("repo");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(repo.join("kept.txt")).unwrap(), "two\n");
    assert_eq!(
        fs::read_to_string(repo.join("committed.txt")).unwrap(),
        "c\n"
    );
    assert_eq!(
        git(&repo, &["status", "--porcelain"]),
        " M kept.txt\n?? a.txt\n?? committed.txt\n"
    );
    assert!(!tree.exists());
    assert_eq!(git(&repo, &["branch", "--list", "openclank/*"]), "");
    assert_eq!(errors(&d), Vec::<String>::new());
}

#[test]
fn a_refuses_when_your_folder_changed_a_file_it_changed_and_applies_nothing() {
    let (mut d, child, checkout) = one_writer();
    let repo = d.root.join("repo");
    fs::write(repo.join("kept.txt"), "yours\n").unwrap();
    apply(&mut d, child);
    let said = errors(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("kept.txt changed since it started"),
        "{}",
        said[0]
    );
    assert!(said[0].contains(&checkout.path), "{}", said[0]);
    assert!(!repo.join("a.txt").exists());
    assert_eq!(
        fs::read_to_string(repo.join("kept.txt")).unwrap(),
        "yours\n"
    );
    // The work stays in its checkout.
    assert_eq!(
        fs::read_to_string(Path::new(&checkout.path).join("kept.txt")).unwrap(),
        "two\n"
    );
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_partway_puts_back_what_was_written_and_keeps_the_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = session(
        vec![delegating("worker", "Change files."), reply("Waiting.")],
        vec![
            reading("r1", "kept.txt"),
            writing("w1", "kept.txt", "two\n"),
            writing("w2", "locked/new.txt", "n\n"),
            reply("Done."),
        ],
    );
    d.say("Change files.");
    d.finish_agents();
    let (child, checkout) = writers(&d).remove(0);
    let repo = d.root.join("repo");
    let locked = repo.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    apply(&mut d, child);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let said = errors(&d);
    assert!(
        said.iter()
            .any(|text| text.contains("Your folder is as it was")),
        "{said:?}"
    );
    assert_eq!(fs::read_to_string(repo.join("kept.txt")).unwrap(), "one\n");
    assert!(!locked.join("new.txt").exists());
    assert!(Path::new(&checkout.path).join("locked/new.txt").exists());
    // With the cause gone, `a` works.
    apply(&mut d, child);
    assert_eq!(fs::read_to_string(locked.join("new.txt")).unwrap(), "n\n");
}

#[test]
fn undo_takes_back_only_the_newest_apply_and_leaves_the_first_and_your_edit() {
    let args = json!({ "agent": "worker", "task": "Write a file." }).to_string();
    let mut d = session(
        vec![
            calls(&[("d1", "delegate", &args), ("d2", "delegate", &args)]),
            writing("m1", "mine.txt", "mine\n"),
            reply("Waiting."),
        ],
        vec![
            writing("w1", "first.txt", "1\n"),
            writing("w2", "second.txt", "2\n"),
            reply("Wrote one."),
            reply("Wrote the other."),
        ],
    );
    d.say("Write two files, and mine.");
    d.finish_agents();
    let both = writers(&d);
    let repo = d.root.join("repo");
    for (child, _) in &both {
        apply(&mut d, *child);
    }
    let landed: Vec<bool> = ["first.txt", "second.txt"]
        .iter()
        .map(|file| repo.join(file).exists())
        .collect();
    assert_eq!(landed, [true, true]);
    d.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    // Which file the second apply brought depends on which writer wrote
    // which; exactly one of them is taken back.
    let left: Vec<bool> = ["first.txt", "second.txt"]
        .iter()
        .map(|file| repo.join(file).exists())
        .collect();
    assert_eq!(left.iter().filter(|kept| **kept).count(), 1, "{left:?}");
    assert_eq!(fs::read_to_string(repo.join("mine.txt")).unwrap(), "mine\n");
}

#[test]
fn d_removes_the_checkout_and_branch_and_nothing_reaches_your_folder() {
    let (mut d, child, checkout) = one_writer();
    d.session
        .handle(Inbound::Command(Command::DiscardAgent(child)), None)
        .unwrap();
    let repo = d.root.join("repo");
    assert!(!Path::new(&checkout.path).exists());
    assert_eq!(git(&repo, &["branch", "--list", "openclank/*"]), "");
    assert!(!repo.join("a.txt").exists());
    // A discarded writer has nothing to apply.
    apply(&mut d, child);
    assert!(errors(&d)[0].contains("no checkout to apply"));
}

#[test]
fn quitting_names_a_writers_work_still_in_its_checkout() {
    let (d, _, checkout) = one_writer();
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender.try_send(Command::Quit).unwrap();
    let Delegation { store, session, .. } = d;
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let named = records.iter().any(|record| {
        matches!(&record.body, RecordBody::Error(error)
            if error.class == "checkouts" && error.message.contains(&checkout.path))
    });
    assert!(named);
}

#[test]
fn after_a_resume_a_writer_left_in_its_checkout_is_named_and_a_still_applies_it() {
    let (d, child, checkout) = one_writer();
    let id = d.session.writer.session();
    let Delegation {
        store,
        session,
        root,
        ..
    } = d;
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let repo = root.join("repo");
    let mut setup = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        crate::workspace::Workspace::open(&repo, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let mut resumed = Session::resume(
        opened,
        setup,
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    let named = events.lock().unwrap().iter().any(|event| {
        matches!(&event.kind, EventKind::Record(appended)
            if matches!(&appended.record.body, RecordBody::Error(error)
                if error.class == "checkouts" && error.message.contains(&checkout.path)))
    });
    assert!(named);
    resumed
        .handle(Inbound::Command(Command::ApplyAgent(child)), None)
        .unwrap();
    resumed.apply_if_asked().unwrap();
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "new\n");
}

#[cfg(unix)]
#[test]
fn a_file_under_a_link_in_your_folder_is_refused_and_nothing_is_written_through_it() {
    let mut d = session(
        vec![delegating("worker", "Write a file."), reply("Waiting.")],
        vec![writing("w1", "linked/x.txt", "x\n"), reply("Done.")],
    );
    d.say("Write a file.");
    d.finish_agents();
    let (child, _) = writers(&d).remove(0);
    let outside = d.root.join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, d.root.join("repo/linked")).unwrap();
    apply(&mut d, child);
    assert!(!outside.join("x.txt").exists());
    assert!(
        errors(&d)
            .iter()
            .any(|text| text.starts_with("Nothing of worker-1's was applied")),
        "{:?}",
        errors(&d)
    );
}

#[cfg(unix)]
#[test]
fn a_pipe_in_the_checkout_isnt_carried_over_and_nothing_waits_on_it() {
    let (mut d, child, checkout) = one_writer();
    let made = Process::new("mkfifo")
        .arg(Path::new(&checkout.path).join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    apply(&mut d, child);
    // Git carries regular files and links only: the rest lands.
    let repo = d.root.join("repo");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "new\n");
    assert!(fs::symlink_metadata(repo.join("pipe")).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_in_the_checkout_that_isnt_text_refuses_the_apply() {
    use std::os::unix::ffi::OsStrExt;
    let (mut d, child, checkout) = one_writer();
    let odd = std::ffi::OsStr::from_bytes(b"odd\xff.txt");
    fs::write(Path::new(&checkout.path).join(odd), "x\n").unwrap();
    apply(&mut d, child);
    let repo = d.root.join("repo");
    assert!(!repo.join("a.txt").exists());
    assert!(errors(&d)[0].contains("isn't text"), "{:?}", errors(&d));
}

#[test]
fn your_diff_prefix_setting_doesnt_move_where_a_file_lands() {
    let mut d = session(
        vec![delegating("worker", "Write a file."), reply("Waiting.")],
        vec![writing("w1", "src/new.txt", "n\n"), reply("Done.")],
    );
    let repo = d.root.join("repo");
    git(&repo, &["config", "diff.noprefix", "true"]);
    git(&repo, &["config", "color.ui", "always"]);
    d.say("Write a file.");
    d.finish_agents();
    let (child, _) = writers(&d).remove(0);
    apply(&mut d, child);
    assert_eq!(fs::read_to_string(repo.join("src/new.txt")).unwrap(), "n\n");
    assert!(!repo.join("new.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_link_in_the_checkout_refuses_the_apply_and_nothing_follows_it() {
    let (mut d, child, checkout) = one_writer();
    std::os::unix::fs::symlink("/dev/zero", Path::new(&checkout.path).join("zero")).unwrap();
    apply(&mut d, child);
    let repo = d.root.join("repo");
    assert!(fs::symlink_metadata(repo.join("zero")).is_err());
    assert!(!repo.join("a.txt").exists());
    assert!(
        errors(&d)[0].contains("zero is a link or a submodule, which isn't applied"),
        "{:?}",
        errors(&d)
    );
}

#[cfg(unix)]
#[test]
fn a_file_that_cant_be_put_back_is_named() {
    use std::os::unix::fs::PermissionsExt;

    use crate::session::apply::{Original, put_back};
    let (d, _, _) = one_writer();
    let repo = d.root.join("repo");
    let locked = repo.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("file.txt"), "applied\n").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let workspace = d.session.files.as_ref().unwrap().workspace();
    let location = workspace
        .locate(&locked.join("file.txt").to_string_lossy())
        .unwrap();
    let unrestored = put_back(&[Original {
        location,
        bytes: Some(b"before\n".to_vec()),
        permissions: None,
        mode_changed: false,
    }]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(unrestored.len(), 1, "{unrestored:?}");
    assert!(
        unrestored[0].starts_with("locked/file.txt"),
        "{unrestored:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_failed_apply_puts_back_a_deleted_executable_as_it_was_and_tells_the_model_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = session(
        vec![
            delegating("worker", "Make a file."),
            reply("Waiting."),
            reply("Noted."),
        ],
        vec![writing("w1", "locked/new.txt", "n\n"), reply("Done.")],
    );
    let repo = d.root.join("repo");
    fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "run.sh"]);
    git(&repo, &["commit", "-q", "-m", "script"]);
    d.say("Make a file.");
    d.finish_agents();
    let (child, checkout) = writers(&d).remove(0);
    fs::remove_file(Path::new(&checkout.path).join("run.sh")).unwrap();
    let locked = repo.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    apply(&mut d, child);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let mode = fs::metadata(repo.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755, "{mode:o}");
    d.say("And?");
    let told = format!("{:?}", d.provider.requests().last().unwrap().messages);
    assert!(!told.contains("The user applied"), "{told}");
}

#[test]
fn an_apply_cut_short_leaves_the_work_to_apply_again() {
    let (mut d, child, _) = one_writer();
    // As a crash leaves it: the start recorded, no outcome.
    d.session
        .append(RecordBody::ApplyStarted(crate::record::ApplyStarted {
            child,
            label: "worker-1".to_owned(),
            files: Vec::new(),
        }))
        .unwrap();
    apply(&mut d, child);
    let repo = d.root.join("repo");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "new\n");
}

/// The exact permission bits of the file at `path`.
#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A session over a repository whose `secret.txt` is 0600 and `run.sh`
/// 0700, whose writer changed both files' content and wrote `then`.
#[cfg(unix)]
fn private_files(then: &[(&str, &str)]) -> Delegation {
    let mut agents = vec![
        reading("r1", "secret.txt"),
        writing("w1", "secret.txt", "new secret\n"),
        reading("r2", "run.sh"),
        writing("w2", "run.sh", "#!/bin/sh\necho new\n"),
    ];
    for (n, (path, content)) in then.iter().enumerate() {
        agents.push(writing(&format!("t{n}"), path, content));
    }
    agents.push(reply("Done."));
    let mut d = session(
        vec![delegating("worker", "Change files."), reply("Waiting.")],
        agents,
    );
    let repo = d.root.join("repo");
    fs::write(repo.join("secret.txt"), "secret\n").unwrap();
    fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
    set_mode(&repo.join("run.sh"), 0o755);
    git(&repo, &["add", "secret.txt", "run.sh"]);
    git(&repo, &["commit", "-q", "-m", "private"]);
    // Permissions Git doesn't track, beyond the executable bit.
    set_mode(&repo.join("secret.txt"), 0o600);
    set_mode(&repo.join("run.sh"), 0o700);
    d.say("Change files.");
    d.finish_agents();
    d
}

#[cfg(unix)]
#[test]
fn a_content_only_apply_keeps_each_files_permissions_and_undo_puts_them_back_exactly() {
    let mut d = private_files(&[]);
    let (child, _) = writers(&d).remove(0);
    apply(&mut d, child);
    let repo = d.root.join("repo");
    assert_eq!(
        fs::read_to_string(repo.join("secret.txt")).unwrap(),
        "new secret\n"
    );
    assert_eq!(mode(&repo.join("secret.txt")), 0o600);
    assert_eq!(mode(&repo.join("run.sh")), 0o700);
    // A later change of only its mode; /undo puts back what it had before.
    set_mode(&repo.join("run.sh"), 0o750);
    d.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert_eq!(
        fs::read_to_string(repo.join("secret.txt")).unwrap(),
        "secret\n"
    );
    assert_eq!(mode(&repo.join("secret.txt")), 0o600);
    assert_eq!(mode(&repo.join("run.sh")), 0o700);
}

#[cfg(unix)]
#[test]
fn a_failed_apply_puts_each_file_back_with_its_exact_permissions() {
    let mut d = private_files(&[("locked/new.txt", "n\n")]);
    let (child, _) = writers(&d).remove(0);
    let repo = d.root.join("repo");
    let locked = repo.join("locked");
    fs::create_dir(&locked).unwrap();
    set_mode(&locked, 0o555);
    apply(&mut d, child);
    set_mode(&locked, 0o755);
    assert_eq!(
        fs::read_to_string(repo.join("secret.txt")).unwrap(),
        "secret\n"
    );
    assert_eq!(mode(&repo.join("secret.txt")), 0o600);
    assert_eq!(
        fs::read_to_string(repo.join("run.sh")).unwrap(),
        "#!/bin/sh\n"
    );
    assert_eq!(mode(&repo.join("run.sh")), 0o700);
}

#[cfg(unix)]
#[test]
fn undo_puts_back_an_applied_change_of_only_a_files_mode_exactly() {
    let mut d = session(
        vec![delegating("worker", "Make a file."), reply("Waiting.")],
        vec![writing("w1", "other.txt", "o\n"), reply("Done.")],
    );
    let repo = d.root.join("repo");
    fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
    set_mode(&repo.join("run.sh"), 0o755);
    git(&repo, &["add", "run.sh"]);
    git(&repo, &["commit", "-q", "-m", "script"]);
    set_mode(&repo.join("run.sh"), 0o700);
    d.say("Make a file.");
    d.finish_agents();
    let (child, checkout) = writers(&d).remove(0);
    set_mode(&Path::new(&checkout.path).join("run.sh"), 0o644);
    apply(&mut d, child);
    assert_eq!(
        mode(&repo.join("run.sh")) & 0o100,
        0,
        "the writer's mode lands"
    );
    d.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert_eq!(mode(&repo.join("run.sh")), 0o700);
    assert!(!repo.join("other.txt").exists());
}

#[test]
fn undo_leaves_alone_an_applied_file_whose_copy_wasnt_kept() {
    let (mut d, child, _) = one_writer();
    apply(&mut d, child);
    let repo = d.root.join("repo");
    // The copy of kept.txt's content before the apply is gone, and you
    // changed the file since.
    let op = d
        .records()
        .0
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ApplyStarted(started) => started
                .files
                .iter()
                .find(|file| file.path == "kept.txt")
                .map(|file| file.op),
            _ => None,
        })
        .unwrap();
    let copy = find_file(&d.store.0, &op.to_string()).unwrap();
    fs::remove_file(copy).unwrap();
    fs::write(repo.join("kept.txt"), "yours since\n").unwrap();
    d.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert_eq!(
        fs::read_to_string(repo.join("kept.txt")).unwrap(),
        "yours since\n"
    );
    let skipped = d.records().0.iter().find_map(|record| match &record.body {
        RecordBody::Undone(done) => Some(done.skipped.clone()),
        _ => None,
    });
    assert!(
        skipped
            .unwrap()
            .iter()
            .any(|why| why.starts_with("kept.txt (what it held before wasn't kept)")),
    );
}

/// The file named `name` in an `undo` folder somewhere beneath `dir`.
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            find_file(&path, name)
        } else {
            (path.file_name()? == name && path.parent()?.file_name()? == "undo").then_some(path)
        }
    })
}

#[test]
fn a_lands_a_deletion_without_complaint() {
    let (mut d, child, checkout) = one_writer();
    fs::remove_file(Path::new(&checkout.path).join("kept.txt")).unwrap();
    apply(&mut d, child);
    assert!(!d.root.join("repo").join("kept.txt").exists());
    assert_eq!(errors(&d), Vec::<String>::new());
}
