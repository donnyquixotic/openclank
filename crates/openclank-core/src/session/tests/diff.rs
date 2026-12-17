//! `/diff` in a session: it reads your folder's changes with OpenClank's
//! own Git calls between turns and shows them without a model call or a
//! record.

use std::path::Path;
use std::process::Command as Process;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::redact::MARKER;
use crate::scratch::Scratch;
use crate::tools::FileTools;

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

/// Asks for the diff of the folder `dir` and returns what `/diff` showed,
/// the records and the provider.
fn diff_shown(dir: &Path) -> (Vec<String>, Vec<RecordBody>, Arc<FakeProvider>) {
    diff_shown_in(crate::workspace::Workspace::open(dir, &[]).unwrap())
}

/// As [`diff_shown`], in `workspace`, opened before.
fn diff_shown_in(
    workspace: crate::workspace::Workspace,
) -> (Vec<String>, Vec<RecordBody>, Arc<FakeProvider>) {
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
    sender.try_send(Command::ShowDiff).unwrap();
    // The closed channel ends the session once nothing else is waiting.
    drop(sender);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let sink = move |event: Event| {
        if let EventKind::Diff(text) = event.kind {
            seen.lock().unwrap().push(text);
        }
    };
    let session =
        Session::start(writer_knowing(&store, &["sk-typed"]), setup, Box::new(sink)).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let shown = shown.lock().unwrap().clone();
    (shown, files::bodies_of(&store), provider)
}

#[test]
fn the_diff_is_shown_redacted_without_a_model_call_or_a_record() {
    let scratch = Scratch::new();
    let repo = scratch.join("repo");
    scratch.file("repo/.env", "KEY=old\n");
    git(&repo, &["init", "-q"]);
    let (shown, ..) = diff_shown(&repo);
    assert_eq!(shown, ["diff .env (new)\n+KEY=old\n"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let (shown, ..) = diff_shown(&repo);
    assert_eq!(shown, ["No changes since the last commit."]);
    std::fs::write(repo.join(".env"), "KEY=sk-typed\n").unwrap();
    let (shown, bodies, provider) = diff_shown(&repo);
    assert!(
        shown[0].starts_with("diff --git a/.env b/.env\n"),
        "{shown:?}"
    );
    assert!(
        shown[0].ends_with(&format!("-KEY=old\n+KEY={MARKER}\n")),
        "{shown:?}"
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
    let (shown, ..) = diff_shown(&scratch);
    assert_eq!(
        shown,
        ["This folder isn't in a Git repository, so /diff has nothing to compare with."]
    );
    let opened = crate::workspace::Workspace::open(&scratch, &[]).unwrap();
    git(&scratch, &["init", "-q"]);
    scratch.file("a.txt", "a\n");
    let (shown, ..) = diff_shown_in(opened);
    assert_eq!(shown, ["diff a.txt (new)\n+a\n"]);
}
