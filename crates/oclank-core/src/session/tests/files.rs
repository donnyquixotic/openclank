//! The file tools in a session: what a turn offers, and how each call is
//! decided, asked about, recorded and run, on a real scratch directory.

use std::fs;
use std::path::Path;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::record::{
    Decision, DenyReason, EditClass, ForSession, PermissionDecided, PolicyDenial, Spill,
    ToolOutcome, ToolStatus,
};
use crate::scratch::Scratch;
use crate::tools::FileTools;
use crate::workspace::Workspace;

pub(super) fn bodies_of(fs: &SimFs) -> Vec<RecordBody> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect()
}

/// A front-end submission of `text`.
pub(super) fn submission(text: &str) -> crate::frontend::Submission {
    crate::frontend::Submission {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Stdin,
    }
}

/// One interactive turn in `mode` over the workspace `root`, the model
/// making `calls` before it answers, each prompt answered with the next of
/// `answers`. Returns the records and the model's first request.
fn turn(
    root: &Path,
    mode: PermissionMode,
    calls: &[(&str, &str, &str)],
    answers: Vec<PromptAnswer>,
) -> (Vec<RecordBody>, Arc<FakeProvider>) {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![fake::calls(calls), reply("done")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.policy = Policy { mode, ..policy() };
    let workspace = Workspace::open(root, &[]).unwrap();
    setup.files = Some(Arc::new(FileTools::new(
        workspace,
        None,
        &crate::permissions::SecretExclusions::default(),
    )));
    let (sender, commands) = mpsc::channel(64);
    let answers = Mutex::new(answers.into_iter());
    let sink = move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        let command = match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => Command::Answer {
                op: requested.op,
                answer: answers
                    .lock()
                    .unwrap()
                    .next()
                    .expect("an unexpected prompt"),
            },
            RecordBody::TurnFinished(_) => Command::Quit,
            _ => return,
        };
        sender.try_send(command).unwrap();
    };
    let mut session = Session::start(writer(&fs), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    (bodies_of(&fs), provider)
}

fn outcomes(bodies: &[RecordBody]) -> Vec<&ToolOutcome> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

fn decisions(bodies: &[RecordBody]) -> Vec<&PermissionDecided> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::PermissionDecided(decided) => Some(decided),
            _ => None,
        })
        .collect()
}

fn prompts(bodies: &[RecordBody]) -> Vec<Option<ForSession>> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ApprovalRequested(requested) => Some(requested.for_session.clone()),
            _ => None,
        })
        .collect()
}

fn text(outcome: &ToolOutcome) -> &str {
    let Spill::Inline(text) = &outcome.result else {
        panic!("a short result spilled");
    };
    text
}

#[test]
fn a_turn_offers_the_file_tools_and_read_only_leaves_out_edits() {
    let root = Scratch::new();
    for (mode, expected) in [
        (
            PermissionMode::Ask,
            vec!["edit", "glob", "grep", "list", "read", "write"],
        ),
        (
            PermissionMode::ReadOnly,
            vec!["glob", "grep", "list", "read"],
        ),
    ] {
        let (bodies, _) = turn(&root, mode, &[], Vec::new());
        let offered = bodies.iter().find_map(|body| match body {
            RecordBody::TurnStarted(started) => started.tools.clone(),
            _ => None,
        });
        assert_eq!(offered.unwrap().as_slice(), expected);
    }
}

#[test]
fn the_prompt_carries_the_workspace_guidance() {
    let root = Scratch::new();
    root.file("AGENTS.md", "Run the tests.");
    let (_, provider) = turn(&root, PermissionMode::Ask, &[], Vec::new());
    let request = &provider.requests()[0];
    assert!(request.system.iter().any(|block| block.text.contains(
        "Repository guidance from AGENTS.md (applies to the whole repository):\nRun the tests."
    )));
}

#[test]
fn reads_inside_run_without_asking_and_excluded_files_are_denied_before_any_intent() {
    let root = Scratch::new();
    root.file("src/lib.rs", "pub fn f() {}\n");
    root.file(".env", "TOKEN=1\n");
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[
            ("a", "read", r#"{"path":"src/lib.rs"}"#),
            ("b", "read", r#"{"path":".env"}"#),
        ],
        Vec::new(),
    );
    let [read, env] = outcomes(&bodies)[..] else {
        panic!("{bodies:?}");
    };
    assert_eq!(read.status, ToolStatus::Ok);
    assert!(text(read).contains("pub fn f() {}"));
    assert_eq!(env.status, ToolStatus::Denied);
    assert_eq!(env.reason, Some(DenyReason::SecretExclusion));
    let intents = bodies
        .iter()
        .filter(|body| matches!(body, RecordBody::ToolIntent(_)))
        .count();
    assert_eq!(intents, 1);
    assert_eq!(prompts(&bodies), []);
}

#[test]
fn a_read_outside_asks_and_yes_for_the_session_covers_its_directory() {
    let root = Scratch::new();
    let outside = Scratch::new();
    outside.file("a.txt", "first\n");
    outside.file("b.txt", "second\n");
    let read = |name: &str| {
        format!(r#"{{"path":"{}"}}"#, outside.join(name).display()).replace('\\', "\\\\")
    };
    let (first, second) = (read("a.txt"), read("b.txt"));
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[("a", "read", &first), ("b", "read", &second)],
        vec![PromptAnswer::ForSession],
    );
    let directory = outside.display().to_string();
    assert_eq!(prompts(&bodies), [Some(ForSession::Reads { directory })]);
    let results: Vec<_> = outcomes(&bodies).into_iter().map(text).collect();
    assert!(
        results[0].contains("first") && results[1].contains("second"),
        "{results:?}"
    );
}

#[test]
fn an_edit_in_ask_mode_asks_records_its_intent_and_saves() {
    let root = Scratch::new();
    root.file("notes.txt", "alpha\n");
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[
            ("a", "read", r#"{"path":"notes.txt"}"#),
            (
                "b",
                "edit",
                r#"{"path":"notes.txt","old_string":"alpha","new_string":"beta"}"#,
            ),
        ],
        vec![PromptAnswer::Yes],
    );
    assert_eq!(prompts(&bodies), [Some(ForSession::Edits)]);
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "beta\n"
    );
    let answered = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::ApprovalAnswered(_)))
        .unwrap();
    let intent = bodies
        .iter()
        .rposition(|body| matches!(body, RecordBody::ToolIntent(_)))
        .unwrap();
    assert!(answered < intent);
    let edited = outcomes(&bodies)[1];
    assert_eq!(edited.edit.map(|edit| edit.class), Some(EditClass::Applied));
    assert!(edited.touched.is_some());
}

#[test]
fn an_edit_outside_asks_every_time_even_in_auto_edit() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let write = |name: &str| {
        format!(
            r#"{{"path":"{}","content":"x"}}"#,
            outside.join(name).display()
        )
        .replace('\\', "\\\\")
    };
    let (first, second) = (write("a.txt"), write("b.txt"));
    let (bodies, _) = turn(
        &root,
        PermissionMode::AutoEdit,
        &[("a", "write", &first), ("b", "write", &second)],
        vec![PromptAnswer::Yes, PromptAnswer::No],
    );
    assert_eq!(prompts(&bodies), [None, None]);
    assert!(outside.join("a.txt").exists());
    assert!(!outside.join("b.txt").exists());
}

#[test]
fn protected_paths_are_never_written() {
    let root = Scratch::new();
    let (bodies, _) = turn(
        &root,
        PermissionMode::AutoEdit,
        &[
            ("a", "write", r#"{"path":".git/config","content":"x"}"#),
            (
                "b",
                "write",
                r#"{"path":".oclank/config.toml","content":"x"}"#,
            ),
        ],
        Vec::new(),
    );
    for decided in decisions(&bodies) {
        assert_eq!(decided.decision, Decision::Deny);
        assert_eq!(decided.deny_reason, Some(Some(PolicyDenial::ProtectedPath)));
    }
    assert!(!root.join(".git").exists() && !root.join(".oclank").exists());
}

#[test]
fn every_read_tool_runs_through_its_intent_and_outcome() {
    let root = Scratch::new();
    root.file("src/lib.rs", "needle\n");
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[
            ("a", "list", "{}"),
            ("b", "glob", r#"{"pattern":"*.rs"}"#),
            ("c", "grep", r#"{"pattern":"needle"}"#),
            ("d", "read", r#"{"path":"src/lib.rs"}"#),
        ],
        Vec::new(),
    );
    let outcomes = outcomes(&bodies);
    assert_eq!(outcomes.len(), 4);
    for outcome in &outcomes {
        assert_eq!(outcome.status, ToolStatus::Ok, "{}", text(outcome));
    }
    assert!(text(outcomes[1]).contains("lib.rs"));
    assert!(text(outcomes[2]).contains(":1: needle"));
    let intents = bodies
        .iter()
        .filter(|body| matches!(body, RecordBody::ToolIntent(_)))
        .count();
    assert_eq!(intents, 4);
}
