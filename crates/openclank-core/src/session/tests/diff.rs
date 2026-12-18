//! `/diff` in a session: it reads changes with OpenClank's own Git calls,
//! on a thread of its own, without a model call or a record.

use std::path::Path;
use std::process::Command as Process;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{ChangesRead, Command};
use crate::record::SessionId;
use crate::redact::MARKER;
use crate::scratch::Scratch;
use crate::tools::FileTools;
use crate::workspace::changes::{Change, Shown};

/// Runs `git` in `dir` as a test sets a repository up.
fn git(dir: &Path, args: &[&str]) {
    let status = Process::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Asks to read `file`'s change in the folder `dir`, or its list, and
/// returns what came back, the records and the provider.
fn read_in(dir: &Path, file: Option<Change>) -> (ChangesRead, Vec<RecordBody>, Arc<FakeProvider>) {
    read_from(
        crate::workspace::Workspace::open(dir, &[]).unwrap(),
        None,
        file,
    )
}

/// As [`read_in`], in `workspace`, opened before, of the writer
/// `checkout`'s checkout or of the folder.
fn read_from(
    workspace: crate::workspace::Workspace,
    checkout: Option<SessionId>,
    file: Option<Change>,
) -> (ChangesRead, Vec<RecordBody>, Arc<FakeProvider>) {
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        workspace,
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::ReadChanges {
            request: 1,
            checkout,
            file,
        })
        .unwrap();
    let (send, read) = std::sync::mpsc::channel();
    let send = Mutex::new(send);
    let sink = move |event: Event| {
        if let EventKind::Changes { read, .. } = event.kind {
            send.lock().unwrap().send(read).unwrap();
        }
    };
    // The session runs until what it read arrives, then the closed channel
    // ends it.
    let waiting = std::thread::spawn(move || {
        let read = read.recv_timeout(Duration::from_secs(30));
        drop(sender);
        read
    });
    let session =
        Session::start(writer_knowing(&store, &["sk-typed"]), setup, Box::new(sink)).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let read = waiting.join().unwrap().unwrap();
    (read, files::bodies_of(&store), provider)
}

#[test]
fn changes_are_read_redacted_without_a_model_call_or_a_record() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/.env", "KEY=old\n");
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    assert_eq!(read_in(&repo, None).0, ChangesRead::Listed(Vec::new()));
    std::fs::write(repo.join(".env"), "KEY=sk-typed\n").unwrap();
    let (ChangesRead::Listed(listed), ..) = read_in(&repo, None) else {
        panic!("no list");
    };
    assert_eq!(listed.len(), 1);
    let (read, bodies, provider) = read_in(&repo, listed.into_iter().next());
    let ChangesRead::Shown(Shown::Diff { text, .. }) = read else {
        panic!("{read:?}");
    };
    assert!(
        text.ends_with(&format!("-KEY=old\n+KEY={MARKER}\n")),
        "{text}"
    );
    assert_eq!(provider.requests(), []);
    assert!(
        bodies.iter().all(|body| !matches!(
            body,
            RecordBody::CommandStarted(_) | RecordBody::CommandRan(_) | RecordBody::UserInput(_)
        )),
        "{bodies:?}"
    );
}

#[test]
fn outside_a_repository_it_says_so_and_a_repository_made_since_counts() {
    let scratch = Scratch::new();
    assert_eq!(
        read_in(&scratch, None).0,
        ChangesRead::Failed(
            "This folder isn't in a Git repository, so /diff has nothing to compare with."
                .to_owned()
        )
    );
    let opened = crate::workspace::Workspace::open(&scratch, &[]).unwrap();
    git(&scratch, &["init", "-q"]);
    scratch.file("a.txt", "a\n");
    let (ChangesRead::Listed(listed), ..) = read_from(opened, None, None) else {
        panic!("no list");
    };
    assert_eq!(listed[0].path, "a.txt");
}

#[test]
fn an_agent_without_a_checkout_has_none_to_show() {
    let scratch = Scratch::new();
    let opened = crate::workspace::Workspace::open(&scratch, &[]).unwrap();
    assert_eq!(
        read_from(opened, Some(SessionId::generate()), None).0,
        ChangesRead::Failed("That agent has no checkout to show.".to_owned())
    );
}

#[test]
fn a_read_still_running_keeps_nothing_waiting_once_the_session_ends() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/a.txt", "a\n");
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    git(&repo, &["config", "filter.slow.clean", "sleep 20; cat"]);
    std::fs::write(repo.join(".gitattributes"), "a.txt filter=slow\n").unwrap();
    std::fs::write(repo.join("a.txt"), "b\n").unwrap();
    let mut setup = setup(Arc::new(FakeProvider::new(Vec::new())), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        crate::workspace::Workspace::open(&repo, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let (sender, commands) = mpsc::channel(8);
    let read = Command::ReadChanges {
        request: 1,
        checkout: None,
        file: None,
    };
    sender.try_send(read).unwrap();
    sender.try_send(Command::Quit).unwrap();
    let held = Arc::new(());
    let in_sink = Arc::clone(&held);
    let sink = move |_: Event| {
        let _ = &in_sink;
    };
    let session =
        Session::start(writer_knowing(&Store::new(), &[]), setup, Box::new(sink)).unwrap();
    let started = std::time::Instant::now();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        Arc::strong_count(&held),
        1,
        "the sink went with the session"
    );
}
