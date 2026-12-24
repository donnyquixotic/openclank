//! The file tools in a session: what a turn offers, and how each call is
//! decided, asked about, recorded and run, on a real scratch directory.

use std::fs;
use std::path::Path;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::record::{DenyReason, EditClass, ForSession, ToolOutcome, ToolStatus};
use crate::scratch::Scratch;
use crate::tools::FileTools;
use crate::workspace::Workspace;

pub(super) fn bodies_of(store: &Store) -> Vec<RecordBody> {
    records_of(store)
        .into_iter()
        .map(|record| record.body)
        .collect()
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
    turn_sending(root, mode, calls, in_order(answers), None, None)
}

/// Answers each prompt with the next of `answers`.
fn in_order(answers: Vec<PromptAnswer>) -> impl FnMut() -> PromptAnswer + Send + 'static {
    let mut answers = answers.into_iter();
    move || answers.next().expect("an unexpected prompt")
}

/// As [`turn`], each prompt answered by `answer`, sending `sent` once the
/// model's calls are recorded, and offering the shell when `shell`
/// runs its commands.
fn turn_sending(
    root: &Path,
    mode: PermissionMode,
    calls: &[(&str, &str, &str)],
    answer: impl FnMut() -> PromptAnswer + Send + 'static,
    sent: Option<Command>,
    shell: Option<Arc<dyn crate::tools::command::CommandBackend>>,
) -> (Vec<RecordBody>, Arc<FakeProvider>) {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![fake::calls(calls), reply("done")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = mode;
    let workspace = Workspace::open(root, &[]).unwrap();
    setup.files = Some(Arc::new(FileTools::new(
        workspace,
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup.shell = shell;
    let (sender, commands) = mpsc::channel(64);
    let answer = Mutex::new(answer);
    let sink = move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        let command = match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => Command::Answer {
                session: None,
                op: requested.op,
                answer: answer.lock().unwrap()(),
            },
            RecordBody::TurnFinished(_) => Command::Quit,
            RecordBody::ModelOutput(_) => match &sent {
                Some(command) => command.clone(),
                None => return,
            },
            _ => return,
        };
        sender.try_send(command).unwrap();
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    (bodies_of(&store), provider)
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
    &outcome.result
}

#[test]
fn a_turn_offers_the_file_tools_and_read_mode_leaves_out_edits() {
    let root = Scratch::new();
    for (mode, expected) in [
        (
            PermissionMode::Ask,
            vec!["edit", "glob", "grep", "list", "read", "todo", "write"],
        ),
        (
            PermissionMode::Read,
            vec!["glob", "grep", "list", "read", "todo"],
        ),
    ] {
        let (_, provider) = turn(&root, mode, &[], Vec::new());
        let requests = provider.requests();
        let offered: Vec<&str> = requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(offered, expected);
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
    assert_eq!(edited.edit, Some(EditClass::Applied));
}

/// One turn in ask mode whose prompts are answered yes once `path` under
/// `root` holds `meanwhile`, as another writer can leave it while a prompt
/// waits.
fn changed_while_asked(
    root: &Path,
    calls: &[(&str, &str, &str)],
    path: &str,
    meanwhile: &'static str,
) -> Vec<RecordBody> {
    let path = root.join(path);
    let answer = move || {
        fs::write(&path, meanwhile).unwrap();
        PromptAnswer::Yes
    };
    turn_sending(root, PermissionMode::Ask, calls, answer, None, None).0
}

#[test]
fn an_edit_approved_after_another_change_to_its_file_keeps_both() {
    let root = Scratch::new();
    root.file("notes.txt", "alpha\nomega\n");
    let bodies = changed_while_asked(
        &root,
        &[
            ("a", "read", r#"{"path":"notes.txt"}"#),
            (
                "b",
                "edit",
                r#"{"path":"notes.txt","old_string":"alpha","new_string":"beta"}"#,
            ),
        ],
        "notes.txt",
        "alpha\nomega\nzeta\n",
    );
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "beta\nomega\nzeta\n"
    );
    let edited = outcomes(&bodies)[1];
    assert_eq!(edited.edit, Some(EditClass::Applied));
    assert!(text(edited).contains("old_string still matched once"));
}

#[test]
fn a_write_approved_after_its_file_changed_or_appeared_is_refused() {
    let root = Scratch::new();
    root.file("notes.txt", "alpha\n");
    let calls = [
        ("a", "read", r#"{"path":"notes.txt"}"#),
        (
            "b",
            "write",
            r#"{"path":"notes.txt","content":"replaced\n"}"#,
        ),
    ];
    let changed = changed_while_asked(&root, &calls, "notes.txt", "other\n");
    let calls = [("a", "write", r#"{"path":"new.txt","content":"replaced\n"}"#)];
    let appeared = changed_while_asked(&root, &calls, "new.txt", "other\n");
    for (bodies, path) in [(changed, "notes.txt"), (appeared, "new.txt")] {
        let refused = outcomes(&bodies).last().copied().unwrap();
        assert_eq!(refused.edit, Some(EditClass::Stale), "{path}");
        assert_eq!(
            fs::read_to_string(root.join(path)).unwrap(),
            "other\n",
            "{path}"
        );
    }
}

#[test]
fn an_edit_outside_asks_every_time_even_in_allow() {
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
        PermissionMode::Allow,
        &[("a", "write", &first), ("b", "write", &second)],
        vec![PromptAnswer::Yes, PromptAnswer::No],
    );
    assert_eq!(prompts(&bodies), [None, None]);
    let calls: Vec<u64> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ApprovalRequested(requested) => Some(requested.call),
            _ => None,
        })
        .collect();
    assert!(calls[0] != calls[1] && !calls.contains(&0), "{calls:?}");
    assert!(outside.join("a.txt").exists());
    assert!(!outside.join("b.txt").exists());
}

#[test]
fn an_edit_in_read_mode_is_a_tool_not_offered_this_turn() {
    let root = Scratch::new();
    let (bodies, _) = turn(
        &root,
        PermissionMode::Read,
        &[("a", "write", r#"{"path":"new.txt","content":"x"}"#)],
        Vec::new(),
    );
    let [outcome] = outcomes(&bodies)[..] else {
        panic!("one outcome");
    };
    assert_eq!(outcome.reason, Some(DenyReason::NotOffered));
    assert_eq!(
        text(outcome),
        r#"The tool "write" is not available this turn; use only the tools offered in this request."#
    );
}

#[test]
fn an_edit_after_a_switch_to_read_is_refused_without_a_prompt() {
    let root = Scratch::new();
    // The switch arrives once the calls are recorded and is taken while the
    // first edit is prepared.
    let (bodies, _) = turn_sending(
        &root,
        PermissionMode::Ask,
        &[
            ("a", "write", r#"{"path":"a.txt","content":"x"}"#),
            ("b", "write", r#"{"path":"b.txt","content":"x"}"#),
        ],
        in_order(Vec::new()),
        Some(Command::SetMode(PermissionMode::Read)),
        None,
    );
    assert_eq!(prompts(&bodies), []);
    let refused = outcomes(&bodies);
    assert_eq!(refused.len(), 2);
    for outcome in refused {
        assert_eq!(outcome.status, ToolStatus::Denied);
        assert_eq!(outcome.reason, Some(DenyReason::Rule));
    }
    assert!(!root.join("a.txt").exists() && !root.join("b.txt").exists());
}

#[test]
fn an_edit_cancelled_while_it_is_prepared_is_cancelled_and_saves_nothing() {
    let root = Scratch::new();
    let (bodies, _) = turn_sending(
        &root,
        PermissionMode::Allow,
        &[("a", "write", r#"{"path":"a.txt","content":"x"}"#)],
        in_order(Vec::new()),
        Some(Command::Cancel),
        None,
    );
    let [outcome] = outcomes(&bodies)[..] else {
        panic!("one call, one outcome");
    };
    assert_eq!(outcome.status, ToolStatus::Cancelled);
    assert_eq!(text(outcome), "Edit cancelled.");
    assert!(!root.join("a.txt").exists());
}

#[test]
fn allow_removes_a_file_the_session_created_and_asks_for_another() {
    let root = Scratch::new();
    root.file("kept.txt", "x");
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let (bodies, _) = turn_sending(
        &root,
        PermissionMode::Allow,
        &[
            ("a", "write", r#"{"path":"scratch.txt","content":"x"}"#),
            (
                "b",
                "edit",
                r#"{"path":"scratch.txt","old_string":"x","new_string":"y"}"#,
            ),
            ("c", "shell", r#"{"command":"rm -f scratch.txt"}"#),
            ("d", "shell", r#"{"command":"rm kept.txt"}"#),
        ],
        in_order(vec![PromptAnswer::No]),
        None,
        Some(Arc::new(backend)),
    );
    assert_eq!(fs::read_to_string(root.join("scratch.txt")).unwrap(), "y");
    assert_eq!(*ran.lock().unwrap(), ["rm -f scratch.txt"]);
    assert_eq!(prompts(&bodies).len(), 1);
}

#[test]
fn a_created_file_a_command_replaced_stays_unremovable_after_an_edit() {
    let root = Scratch::new();
    root.file("kept.txt", "x\nimportant work\n");
    let mut backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let (kept, scratch) = (root.join("kept.txt"), root.join("scratch.txt"));
    backend.effect = Arc::new(move |command| {
        if command == "mv kept.txt scratch.txt" {
            fs::rename(&kept, &scratch).unwrap();
        }
    });
    let (bodies, _) = turn_sending(
        &root,
        PermissionMode::Allow,
        &[
            ("a", "write", r#"{"path":"scratch.txt","content":"x"}"#),
            ("b", "shell", r#"{"command":"mv kept.txt scratch.txt"}"#),
            ("c", "read", r#"{"path":"scratch.txt"}"#),
            (
                "d",
                "edit",
                r#"{"path":"scratch.txt","old_string":"x","new_string":"y"}"#,
            ),
            ("e", "shell", r#"{"command":"rm scratch.txt"}"#),
        ],
        in_order(vec![PromptAnswer::No]),
        None,
        Some(Arc::new(backend)),
    );
    assert_eq!(
        fs::read_to_string(root.join("scratch.txt")).unwrap(),
        "y\nimportant work\n"
    );
    assert_eq!(*ran.lock().unwrap(), ["mv kept.txt scratch.txt"]);
    assert_eq!(prompts(&bodies).len(), 1);
}

#[test]
fn a_todo_call_sets_the_list_without_asking_in_any_mode() {
    let root = Scratch::new();
    let list =
        r#"{"items":[{"text":"read","status":"done"},{"text":"fix","status":"in_progress"}]}"#;
    for mode in [PermissionMode::Read, PermissionMode::Ask] {
        let (bodies, _) = turn(&root, mode, &[("a", "todo", list)], Vec::new());
        let outcome = outcomes(&bodies)[0];
        assert_eq!(outcome.status, ToolStatus::Ok, "{mode:?}");
        assert_eq!(outcome.result, "Todo\n[x] read\n[~] fix", "{mode:?}");
        assert!(prompts(&bodies).is_empty(), "{mode:?}");
    }
}

#[test]
fn protected_paths_are_never_written() {
    let root = Scratch::new();
    let (bodies, _) = turn(
        &root,
        PermissionMode::Allow,
        &[
            ("a", "write", r#"{"path":".git/config","content":"x"}"#),
            (
                "b",
                "write",
                r#"{"path":".openclank/config.toml","content":"x"}"#,
            ),
        ],
        Vec::new(),
    );
    let denied = outcomes(&bodies);
    assert_eq!(denied.len(), 2);
    for outcome in denied {
        assert_eq!(outcome.status, ToolStatus::Denied);
        assert_eq!(outcome.reason, Some(DenyReason::ProtectedPath));
    }
    assert!(!root.join(".git").exists() && !root.join(".openclank").exists());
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

#[test]
fn a_call_with_an_argument_its_tool_doesnt_take_is_refused_naming_it() {
    let root = Scratch::new();
    root.file("src/lib.rs", "pub fn f() {}\n");
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[
            (
                "a",
                "read",
                r#"{"path":"src/lib.rs","description":"the library"}"#,
            ),
            ("b", "read", r#"{"path":7}"#),
        ],
        Vec::new(),
    );

    let [unknown, wrong] = outcomes(&bodies)[..] else {
        panic!("{bodies:?}");
    };
    assert_eq!(unknown.status, ToolStatus::Error);
    assert_eq!(
        text(unknown),
        r#"Invalid arguments for "read": `description` is not an argument this tool takes."#
    );
    assert_eq!(
        text(wrong),
        r#"Invalid arguments for "read": `path` must be a string."#
    );
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::ToolIntent(_)))
    );
}

#[test]
fn a_read_of_a_missing_path_names_it() {
    let root = Scratch::new();
    let (bodies, _) = turn(
        &root,
        PermissionMode::Ask,
        &[("a", "read", r#"{"path":"src/gone.rs"}"#)],
        Vec::new(),
    );
    let [outcome] = outcomes(&bodies)[..] else {
        panic!("{bodies:?}");
    };
    assert_eq!(outcome.status, ToolStatus::Error);
    assert_eq!(text(outcome), "src/gone.rs does not exist.");
}

/// Runs `session` on `commands` until it ends.
fn run_once(session: Session, commands: Receiver<Command>) {
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
}

#[test]
fn reads_allowed_outside_go_with_a_fork_and_not_with_a_resume() {
    let root = Scratch::new();
    let outside = Scratch::new();
    outside.file("a.txt", "first\n");
    outside.file("b.txt", "second\n");
    let read = |name: &str| {
        format!(r#"{{"path":"{}"}}"#, outside.join(name).display()).replace('\\', "\\\\")
    };
    let store = Store::new();
    let setup_reading = |name: &str| {
        let provider = Arc::new(FakeProvider::new(vec![
            calls(&[("r", "read", &read(name))]),
            reply("done"),
        ]));
        let mut setup = setup(provider, &PLAIN);
        setup.files = Some(Arc::new(FileTools::new(
            Workspace::open(&root, &[]).unwrap(),
            None,
            &crate::permissions::Exclusions::default(),
            Arc::default(),
        )));
        setup
    };
    // Answers yes for the session and ends the turn with `then`, counting
    // the prompts and keeping the fork written.
    let asked = Arc::new(Mutex::new(0));
    let forked = Arc::new(Mutex::new(None));
    let sink = |then: Command| {
        let (sender, commands) = mpsc::channel(64);
        let (asked, forked) = (Arc::clone(&asked), Arc::clone(&forked));
        let sink = move |event: Event| {
            let command = match event.kind {
                EventKind::Forked { fork, reads } => {
                    *forked.lock().unwrap() = Some((fork, reads));
                    return;
                }
                EventKind::Record(appended) => match appended.record.body {
                    RecordBody::ApprovalRequested(requested) => {
                        *asked.lock().unwrap() += 1;
                        Command::Answer {
                            session: None,
                            op: requested.op,
                            answer: PromptAnswer::ForSession,
                        }
                    }
                    RecordBody::TurnFinished(_) => then.clone(),
                    _ => return,
                },
                _ => return,
            };
            sender.try_send(command).unwrap();
        };
        (Box::new(sink) as EventSink, commands)
    };
    let (events, commands) = sink(Command::Fork { at: None });
    let mut original = Session::start(writer(&store), setup_reading("a.txt"), events).unwrap();
    original.submit("go".to_owned(), InputSource::Tui).unwrap();
    run_once(original, commands);
    assert_eq!(*asked.lock().unwrap(), 1);
    let (fork, reads) = forked.lock().unwrap().take().unwrap();
    assert_eq!(reads, [outside.to_path_buf()]);
    for (kept, prompts) in [(true, 1), (false, 2)] {
        let (events, commands) = sink(Command::Quit);
        let opened = crate::record::open(&store.0, fork, Arc::new(Redactor::new())).unwrap();
        let mut session = Session::resume(opened, setup_reading("b.txt"), events).unwrap();
        if kept {
            session.keep_reads(reads.clone());
        }
        session.submit("more".to_owned(), InputSource::Tui).unwrap();
        run_once(session, commands);
        assert_eq!(*asked.lock().unwrap(), prompts, "kept: {kept}");
    }
}
