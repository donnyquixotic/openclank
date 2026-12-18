//! Writers in your folder: an agent that changes files works beside the
//! others in the session's folder, in a Git repository or not, sees what
//! you haven't committed, and leaves its work there, with nothing to apply.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

use super::delegate::{Delegation, agent};
use super::*;
use crate::frontend::{Command, Submission};
use crate::permissions::Exclusions;
use crate::record::{AgentEnding, AgentReport, Sandbox, ShutdownReason, ToolOutcome, ToolStatus};
use crate::workspace::Workspace;

/// Runs `git` in `dir` as a test sets a repository up.
fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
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

/// A call of `tool` with `args`.
fn call(id: &str, tool: &str, args: &serde_json::Value) -> Vec<Scripted> {
    calls(&[(id, tool, &args.to_string())])
}

/// Two writers, `a` and `b`, each on its own model, answering with `a`'s
/// and `b`'s responses, and a session in `mode` that delegates to both at
/// once and then answers with `then`; its repository holds `files`,
/// committed.
fn two_writers(
    files: &[(&str, &str)],
    a: Vec<Vec<Scripted>>,
    b: Vec<Vec<Scripted>>,
    then: Vec<Vec<Scripted>>,
) -> Delegation {
    let models = FakeModels {
        models: vec![
            ("a".to_owned(), Arc::new(FakeProvider::new(a))),
            ("b".to_owned(), Arc::new(FakeProvider::new(b))),
        ],
        ..FakeModels::default()
    };
    let writer_a = agent(
        "name: writer-a\ndescription: Writes.\nmodel: fake/a",
        "Write.",
    );
    let writer_b = agent(
        "name: writer-b\ndescription: Writes.\nmodel: fake/b",
        "Write.",
    );
    let mut agents = vec![
        ("user/writer-a.md", writer_a.as_str()),
        ("user/writer-b.md", writer_b.as_str()),
    ];
    let in_repo: Vec<(String, &str)> = files
        .iter()
        .map(|(path, text)| (format!("repo/{path}"), *text))
        .collect();
    agents.extend(in_repo.iter().map(|(path, text)| (path.as_str(), *text)));
    let both = json!({ "agent": "writer-a", "task": "Do a." }).to_string();
    let other = json!({ "agent": "writer-b", "task": "Do b." }).to_string();
    let mut responses = vec![calls(&[
        ("d1", "delegate", &both),
        ("d2", "delegate", &other),
    ])];
    responses.extend(then);
    let d = Delegation::with(
        &agents,
        responses,
        PermissionMode::AutoEdit,
        None,
        models,
        Roles::default(),
    );
    let repo = d.root.join("repo");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    d
}

fn reports(d: &Delegation) -> Vec<AgentReport> {
    d.records()
        .0
        .into_iter()
        .filter_map(|record| match record.body {
            RecordBody::AgentReport(report) => Some(report),
            _ => None,
        })
        .collect()
}

/// The outcomes of the calls the agent `label` made.
fn agent_outcomes(d: &Delegation, label: &str) -> Vec<ToolOutcome> {
    let (parent, _) = d.records();
    let child = parent
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) if delegated.label.as_deref() == Some(label) => {
                Some(delegated.child)
            }
            _ => None,
        })
        .unwrap();
    crate::record::read(&d.store.0, child)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn two_writers_started_together_leave_their_work_in_the_folder_and_see_what_wasnt_committed() {
    let mut d = two_writers(
        &[("notes.txt", "committed\n")],
        vec![
            call("r", "read", &json!({ "path": "notes.txt" })),
            call("w", "write", &json!({ "path": "a.txt", "content": "a\n" })),
            reply("Wrote a."),
        ],
        vec![
            call("w", "write", &json!({ "path": "b.txt", "content": "b\n" })),
            reply("Wrote b."),
        ],
        vec![reply("Both started.")],
    );
    let repo = d.root.join("repo");
    fs::write(repo.join("notes.txt"), "not committed yet\n").unwrap();
    d.say("Do a and b.");
    d.finish_agents();
    let endings: Vec<AgentEnding> = reports(&d).iter().map(|report| report.ending).collect();
    assert_eq!(endings, [AgentEnding::Finished; 2]);
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
    assert_eq!(fs::read_to_string(repo.join("b.txt")).unwrap(), "b\n");
    assert!(
        agent_outcomes(&d, "writer-a-1")[0]
            .result
            .contains("not committed yet")
    );
    assert!(!repo.join(".openclank/worktrees").exists());
    let branches = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["branch", "--list"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&branches.stdout).lines().count(), 1);
}

#[test]
fn two_writers_edits_to_one_file_land_one_after_the_other_and_an_overlapping_one_is_refused() {
    let gate = Arc::new(AtomicBool::new(false));
    let mut later = vec![Scripted::Gate(Arc::clone(&gate))];
    later.extend(call(
        "e1",
        "edit",
        &json!({ "path": "list.txt", "old_string": "omega", "new_string": "OMEGA" }),
    ));
    let mut d = two_writers(
        &[("list.txt", "alpha\nmiddle\nomega\n")],
        vec![
            call("r", "read", &json!({ "path": "list.txt" })),
            call(
                "e",
                "edit",
                &json!({ "path": "list.txt", "old_string": "alpha", "new_string": "ALPHA" }),
            ),
            reply("Changed alpha."),
        ],
        vec![
            call("r", "read", &json!({ "path": "list.txt" })),
            later,
            call(
                "e2",
                "edit",
                &json!({ "path": "list.txt", "old_string": "alpha", "new_string": "beta" }),
            ),
            reply("Changed omega."),
        ],
        vec![reply("Both started.")],
    );
    d.say("Change both ends.");
    // writer-b waits until writer-a has saved its edit.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while agent_outcomes(&d, "writer-a-1").len() < 2 {
        assert!(std::time::Instant::now() < deadline, "writer-a never saved");
        block_on(std::future::poll_fn(|cx| {
            d.session.poll_background(cx);
            std::task::Poll::Ready(())
        }));
    }
    gate.store(true, Ordering::SeqCst);
    d.finish_agents();
    let repo = d.root.join("repo");
    assert_eq!(
        fs::read_to_string(repo.join("list.txt")).unwrap(),
        "ALPHA\nmiddle\nOMEGA\n"
    );
    let b = agent_outcomes(&d, "writer-b-1");
    assert_eq!(b[1].status, ToolStatus::Ok, "{}", b[1].result);
    assert_eq!(b[2].status, ToolStatus::Error, "{}", b[2].result);
}

#[test]
fn in_full_auto_a_writers_command_runs_in_the_sessions_sandbox() {
    let backend = shell::Backend::default();
    let (ran, placed) = (Arc::clone(&backend.ran), Arc::clone(&backend.placed));
    let writer = agent("name: fixer\ndescription: Fixes.\nmodel: fake/a", "Fix.");
    let models = FakeModels {
        models: vec![(
            "a".to_owned(),
            Arc::new(FakeProvider::new(vec![
                call("s", "shell", &json!({ "command": "make" })),
                reply("Built."),
            ])),
        )],
        ..FakeModels::default()
    };
    let task = json!({ "agent": "fixer", "task": "Build it." }).to_string();
    let mut d = Delegation::with(
        &[("user/fixer.md", &writer)],
        vec![calls(&[("d", "delegate", &task)]), reply("Started.")],
        PermissionMode::FullAuto,
        Some(backend),
        models,
        Roles::default(),
    );
    d.say("Build it.");
    d.finish_agents();
    assert_eq!(*ran.lock().unwrap(), ["make"]);
    assert_eq!(*placed.lock().unwrap(), [Sandbox::Sandboxed]);
}

#[test]
fn exec_waits_for_two_writers_and_ends_with_their_work_in_the_folder() {
    let d = two_writers(
        &[],
        vec![
            call("w", "write", &json!({ "path": "a.txt", "content": "a\n" })),
            reply("Wrote a."),
        ],
        vec![
            call("w", "write", &json!({ "path": "b.txt", "content": "b\n" })),
            reply("Wrote b."),
        ],
        vec![
            reply("Waiting for both."),
            reply("Both are done."),
            reply("Both are done."),
        ],
    );
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Write a and b.".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let Delegation {
        store,
        session,
        root,
        ..
    } = d;
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(fs::read_to_string(root.join("repo/a.txt")).unwrap(), "a\n");
    assert_eq!(fs::read_to_string(root.join("repo/b.txt")).unwrap(), "b\n");
    let records = crate::record::read(&store.0, id).unwrap();
    let written = serde_json::to_string(&records).unwrap();
    assert!(!written.contains("checkout"), "{written}");
    assert!(matches!(
        &records.last().unwrap().body,
        RecordBody::Shutdown(shutdown) if shutdown.reason == ShutdownReason::ExecDone
    ));
}

#[test]
fn a_session_an_older_build_recorded_with_an_apply_and_a_discard_still_resumes() {
    use crate::record::{
        Applied, AppliedFile, ApplyStarted, Checkout, Delegated, Discarded, Header, SCHEMA,
        SessionId, TurnStarted,
    };
    let store = Store::new();
    let mut writer = writer(&store);
    let id = writer.session();
    let (worker, other) = (SessionId::generate(), SessionId::generate());
    let delegated = |child, label: &str| {
        RecordBody::Delegated(Delegated {
            op: Seq(2),
            child,
            agent: "worker".to_owned(),
            label: Some(label.to_owned()),
            checkout: Some(Checkout {
                path: format!("/work/proj/.openclank/worktrees/{label}-abcd"),
                branch: format!("openclank/{label}-abcd"),
                base: "0123456789abcdef".to_owned(),
            }),
        })
    };
    let report = |child, label: &str| {
        RecordBody::AgentReport(AgentReport {
            child,
            label: label.to_owned(),
            ending: AgentEnding::Finished,
            text: "Done.".to_owned(),
            files: vec!["a.txt".to_owned()],
        })
    };
    for body in [
        RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: "/work/proj".to_owned(),
            model: binding("fake"),
            openclank: "0.0.0".to_owned(),
            forked: None,
        }),
        delegated(worker, "worker-1"),
        delegated(other, "worker-2"),
        report(worker, "worker-1"),
        report(other, "worker-2"),
        // An apply was a turn of its own.
        RecordBody::TurnStarted(TurnStarted {
            turn: 1,
            inputs: Vec::new(),
            mode: PermissionMode::Ask,
            model: binding("fake"),
        }),
        RecordBody::ApplyStarted(ApplyStarted {
            child: worker,
            label: "worker-1".to_owned(),
            files: vec![AppliedFile {
                op: Seq(8),
                path: "a.txt".to_owned(),
            }],
        }),
        RecordBody::Applied(Applied {
            child: worker,
            label: "worker-1".to_owned(),
            files: vec!["a.txt".to_owned()],
        }),
        RecordBody::Discarded(Discarded { child: other }),
    ] {
        writer.append(body).unwrap();
    }
    drop(writer);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(vec![reply("Ok.")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    // A workspace, so `/undo` looks at the records rather than stopping
    // for want of file tools.
    let root = Scratch::new();
    root.file("a.txt", "applied\n");
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    let mut session = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    // The apply isn't taken back: an undo reaches only this build's turns.
    session.undo(None, false).unwrap();
    session
        .submit("Go on.".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let errors: Vec<&str> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Error(error) => Some(error.message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(errors, ["Nothing to undo."]);
    let request = format!("{:?}", provider.requests()[0].messages);
    assert!(
        request.contains("The user applied worker-1's changes to their folder"),
        "{request}"
    );
}
