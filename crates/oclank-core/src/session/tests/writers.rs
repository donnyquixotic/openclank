//! Writers in their own checkouts: in a Git repository with a commit, an
//! agent that can edit runs in the background in a worktree of its own,
//! from the last commit, and its report names what it changed there.

use std::fs;
use std::path::Path;
use std::process::Command as Process;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

use super::delegate::{Delegation, delegating};
use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::record::{AgentReport, ToolOutcome};

/// Runs `git` in `dir` as a test sets a repository up.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Process::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A session over a scratch repository with a commit, in `mode`, whose
/// agents run on their own model answering with `agents`.
fn writing(
    responses: Vec<Vec<Scripted>>,
    agents: Vec<Vec<Scripted>>,
    mode: PermissionMode,
) -> (Delegation, Arc<FakeProvider>) {
    let agents = Arc::new(FakeProvider::new(agents));
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(&agents))],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let d = Delegation::with(&[], responses, mode, None, models, roles);
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    (d, agents)
}

fn writing_file(id: &str, path: &str) -> Vec<Scripted> {
    let args = json!({ "path": path, "content": "made\n" }).to_string();
    calls(&[(id, "write", &args)])
}

fn reports(records: &[Record]) -> Vec<AgentReport> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::AgentReport(report) => Some(report.clone()),
            _ => None,
        })
        .collect()
}

fn outcomes(records: &[Record]) -> Vec<ToolOutcome> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn two_writers_finish_separate_tasks_in_their_own_checkouts_without_touching_your_folder() {
    let args = json!({ "agent": "worker", "task": "Make a file." }).to_string();
    let (mut d, _) = writing(
        vec![
            calls(&[("d1", "delegate", &args), ("d2", "delegate", &args)]),
            reply("Waiting."),
        ],
        vec![
            writing_file("w1", "a.txt"),
            writing_file("w2", "b.txt"),
            reply("Made a.txt."),
            reply("Made b.txt."),
        ],
        PermissionMode::AutoEdit,
    );
    fs::write(d.root.join("repo/AGENTS.md"), "Changed, not committed.\n").unwrap();
    d.say("Make two files.");
    let started = outcomes(&d.records().0);
    assert!(
        started[0]
            .result
            .starts_with("Started worker-1 in the background, in its own checkout at "),
        "{}",
        started[0].result
    );
    assert!(
        started[0]
            .result
            .contains("The 1 uncommitted change in the user's folder isn't there.")
    );
    d.finish_agents();
    let repo = d.root.join("repo");
    assert!(!repo.join("a.txt").exists() && !repo.join("b.txt").exists());
    let mut changed: Vec<Vec<String>> = reports(&d.records().0)
        .into_iter()
        .map(|report| report.files)
        .collect();
    changed.sort();
    assert_eq!(changed, [["a.txt"], ["b.txt"]]);
    let worktrees = fs::read_dir(repo.join(".oclank/worktrees"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("worker-"))
        .count();
    assert_eq!(worktrees, 2);
    // Your folder's status shows only your own change.
    assert_eq!(git(&repo, &["status", "--porcelain"]), " M AGENTS.md\n");
}

#[test]
fn a_writer_that_changed_nothing_leaves_no_checkout_or_branch() {
    let (mut d, _) = writing(
        vec![delegating("worker", "Look, then stop."), reply("Waiting.")],
        vec![reply("Nothing to do.")],
        PermissionMode::AutoEdit,
    );
    d.say("Go.");
    d.finish_agents();
    let reported = reports(&d.records().0);
    assert_eq!(reported[0].files, Vec::<String>::new());
    assert!(
        reported[0]
            .text
            .ends_with("It changed no files, so its checkout was removed."),
        "{}",
        reported[0].text
    );
    let repo = d.root.join("repo");
    assert_eq!(git(&repo, &["branch", "--list", "oclank/*"]), "");
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn yes_for_the_session_to_your_edit_through_a_real_approval_lets_a_running_writers_next_edit_pass()
{
    let gate = Arc::new(AtomicBool::new(false));
    let mut waiting = vec![Scripted::Gate(Arc::clone(&gate))];
    waiting.extend(calls(&[("g1", "glob", r#"{"pattern":"*.md"}"#)]));
    let (d, _) = writing(
        vec![
            delegating("worker", "Make a file."),
            writing_file("m1", "mine.txt"),
            reply("Done."),
        ],
        vec![waiting, writing_file("w1", "theirs.txt"), reply("Made it.")],
        PermissionMode::Ask,
    );
    let Delegation { store, session, .. } = d;
    let id = session.writer.session();
    let (sender, commands) = mpsc::channel(8);
    let answering = sender.clone();
    let opened = Arc::clone(&gate);
    // Your own edit's prompt is answered "yes for this session"; then the
    // writer goes on. A prompt of the writer's would get no answer.
    *session.events.lock().unwrap() = Box::new(move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        match &appended.record.body {
            RecordBody::ApprovalRequested(requested) if event.session == id => {
                answering
                    .try_send(Command::Answer {
                        session: None,
                        op: requested.op,
                        answer: PromptAnswer::ForSession,
                    })
                    .unwrap();
            }
            RecordBody::ApprovalAnswered(_) if event.session == id => {
                opened.store(true, Ordering::SeqCst);
            }
            // The writer asking, or ending, ends the session.
            RecordBody::ApprovalRequested(_) | RecordBody::AgentReport(_) => {
                answering.try_send(Command::Quit).ok();
            }
            _ => {}
        }
    });
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "Make two files.".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    drop(sender);
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let parent = crate::record::read(&store.0, id).unwrap();
    let (child, checkout) = parent
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => {
                Some((delegated.child, delegated.checkout.clone().unwrap()))
            }
            _ => None,
        })
        .unwrap();
    let records = crate::record::read(&store.0, child).unwrap();
    assert!(
        !records
            .iter()
            .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_))),
        "the writer's edit asked"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&checkout.path).join("theirs.txt")).unwrap(),
        "made\n"
    );
}
