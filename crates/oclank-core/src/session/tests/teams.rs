//! Teams, with the setting on: a named `delegate` call starts a teammate in
//! the team's one checkout, teammates message each other and the lead and
//! share a task list, go idle when a turn ends and wake for a message, and
//! the team ends when you apply or discard its work.

use std::fs;
use std::future::poll_fn;
use std::path::PathBuf;
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::delegate::{Delegation, agent};
use super::writers::git;
use super::*;
use crate::agents::{Agents, Sources};
use crate::frontend::{Command, PromptAnswer, Submission};
use crate::permissions::Exclusions;
use crate::record::{
    AgentEnding, AgentReport, SessionId, ShutdownReason, TaskStatus, TeamMessage, TeamTasks,
    ToolStatus,
};
use crate::redact::Redactor;
use crate::session::inbox::Inbound;
use crate::session::team::{MemberState, Membership, Team};
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// A lead over a scratch repository with a commit holding `shared.txt`,
/// with teams on and the agents `alpha` and `beta`, each on a model of its
/// own answering with its script.
fn team(
    lead: Vec<Vec<Scripted>>,
    alpha: Vec<Vec<Scripted>>,
    beta: Vec<Vec<Scripted>>,
    mode: PermissionMode,
) -> Delegation {
    let models = FakeModels {
        models: vec![
            ("alpha".to_owned(), Arc::new(FakeProvider::new(alpha))),
            ("beta".to_owned(), Arc::new(FakeProvider::new(beta))),
        ],
        ..FakeModels::default()
    };
    let files = [
        (
            "user/alpha.md",
            agent(
                "name: alpha\ndescription: Works.\nmodel: fake/alpha",
                "Work.",
            ),
        ),
        (
            "user/beta.md",
            agent("name: beta\ndescription: Works.\nmodel: fake/beta", "Work."),
        ),
        ("repo/shared.txt", "one\ntwo\n".to_owned()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let mut d = Delegation::with(&files, lead, mode, None, models, Roles::default());
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    d.session.team = Some(Membership::lead());
    d
}

/// A `delegate` call starting `agent` as the teammate `name` on `task`.
fn teammate(id: &str, agent: &str, name: &str, task: &str) -> (String, String, String) {
    let args = json!({ "agent": agent, "name": name, "task": task }).to_string();
    (id.to_owned(), "delegate".to_owned(), args)
}

/// One model output making `calls`, each an id, a tool and its arguments.
fn making(calls: &[(String, String, String)]) -> Vec<Scripted> {
    let made: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|(id, tool, args)| (id.as_str(), tool.as_str(), args.as_str()))
        .collect();
    fake::calls(&made)
}

fn call(id: &str, tool: &str, args: &serde_json::Value) -> (String, String, String) {
    (id.to_owned(), tool.to_owned(), args.to_string())
}

/// The team's checkout, from the first teammate's `delegated` record.
fn checkout(records: &[Record]) -> PathBuf {
    records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => delegated.checkout.as_ref(),
            _ => None,
        })
        .map(|checkout| PathBuf::from(&checkout.path))
        .unwrap()
}

fn messages(records: &[Record]) -> Vec<TeamMessage> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::TeamMessage(message) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn last_tasks(records: &[Record]) -> Option<TeamTasks> {
    records.iter().rev().find_map(|record| match &record.body {
        RecordBody::TeamTasks(tasks) => Some(tasks.clone()),
        _ => None,
    })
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

/// The sessions of the teammates, in the order they started.
fn teammates(records: &[Record]) -> Vec<SessionId> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Delegated(delegated) if delegated.teammate => Some(delegated.child),
            _ => None,
        })
        .collect()
}

/// Polls the background until `done` holds, for at most five seconds.
fn run_until(session: &mut Session, mut done: impl FnMut(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    block_on(poll_fn(|cx| {
        session.poll_background(cx);
        if done(session) || Instant::now() > deadline {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }));
}

/// The call `child` asks about first, once it asks.
fn asked(store: &Scratch, child: SessionId) -> Option<Op> {
    crate::record::read(store, child)
        .unwrap()
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ApprovalRequested(requested) => Some(requested.op),
            _ => None,
        })
}

/// Whether `child` finished a turn.
fn finished_a_turn(store: &Scratch, child: SessionId) -> bool {
    crate::record::read(store, child)
        .unwrap()
        .iter()
        .any(|record| matches!(record.body, RecordBody::TurnFinished(_)))
}

/// Answers yes to the first prompt of each of `children`, in turn, each
/// once `child` asks, running it until its turn ends.
fn approve_in_turn(d: &mut Delegation, children: &[SessionId]) {
    let store = Arc::clone(&d.store.0);
    run_until(&mut d.session, |_| {
        children.iter().all(|&child| asked(&store, child).is_some())
    });
    for &child in children {
        let op = asked(&store, child).unwrap();
        let answer = Command::Answer {
            session: Some(child),
            op,
            answer: PromptAnswer::Yes,
        };
        d.session.answer_agent(child, answer).unwrap();
        run_until(&mut d.session, |_| finished_a_turn(&store, child));
    }
}

/// Runs `d`'s lead headless on `prompt` until it ends; its records, the
/// store and the scratch directory, which goes with it.
fn exec(d: Delegation, prompt: &str) -> (Vec<Record>, Store, Scratch) {
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: prompt.to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let Delegation {
        root,
        store,
        session,
        ..
    } = d;
    let id = session.writer.session();
    // A team that never falls quiet quits after ten seconds instead of
    // hanging the test.
    let quit = CancellationToken::new();
    let watchdog = quit.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        watchdog.cancel();
    });
    block_on(session.run(commands, Ending::Exec, quit)).unwrap();
    (crate::record::read(&store.0, id).unwrap(), store, root)
}

#[test]
fn a_teammate_takes_a_task_tells_the_lead_goes_idle_and_exec_ends_once_the_team_is_quiet() {
    let lead = vec![
        making(&[
            call("t1", "task_add", &json!({ "text": "Write a.txt" })),
            teammate("d1", "alpha", "api", "Take task 1."),
        ]),
        reply("Started api."),
        reply("Noted."),
        reply("Noted."),
    ];
    let alpha = vec![
        making(&[
            call(
                "u1",
                "task_update",
                &json!({ "id": 1, "status": "in_progress" }),
            ),
            call(
                "w1",
                "write",
                &json!({ "path": "a.txt", "content": "made\n" }),
            ),
            call("u2", "task_update", &json!({ "id": 1, "status": "done" })),
            call(
                "m1",
                "send_message",
                &json!({ "to": "lead", "message": "a.txt is ready" }),
            ),
        ]),
        reply("Did task 1."),
    ];
    let d = team(lead, alpha, Vec::new(), PermissionMode::AutoEdit);
    let repo = d.root.join("repo");
    let (records, store, _root) = exec(d, "Have a team write a.txt.");
    let checkout = checkout(&records);
    assert_eq!(
        fs::read_to_string(checkout.join("a.txt")).unwrap(),
        "made\n"
    );
    assert!(!repo.join("a.txt").exists());
    let received = messages(&records);
    assert!(
        received.iter().any(|message| message.from == "api"
            && !message.idle
            && message.text == "a.txt is ready")
    );
    assert!(
        received
            .iter()
            .any(|message| message.from == "api" && message.idle && message.text == "Did task 1.")
    );
    let tasks = last_tasks(&records).unwrap().tasks;
    assert_eq!(tasks[0].status, TaskStatus::Done);
    assert_eq!(tasks[0].owner.as_deref(), Some("api"));
    // Exec stopped the idle teammate, leaving its work in the checkout.
    let [report] = &reports(&records)[..] else {
        panic!("one report");
    };
    assert_eq!(report.ending, AgentEnding::Stopped);
    assert_eq!(report.files, ["a.txt"]);
    assert!(matches!(
        &records.last().unwrap().body,
        RecordBody::Shutdown(shutdown) if shutdown.reason == ShutdownReason::ExecDone
    ));
    let api = crate::record::read(&store.0, teammates(&records)[0]).unwrap();
    assert!(api.iter().all(|record| !matches!(
        &record.body,
        RecordBody::ToolOutcome(outcome) if outcome.status != ToolStatus::Ok
    )));
}

#[test]
fn a_message_wakes_an_idle_teammate_with_its_history_and_says_whose_words_it_is() {
    let lead = vec![
        making(&[
            teammate("d1", "alpha", "api", "Wait for ui."),
            teammate("d2", "beta", "ui", "Tell api where the trait is."),
        ]),
        reply("Started."),
        reply("Noted."),
        reply("Noted."),
        reply("Noted."),
        reply("Noted."),
    ];
    let alpha = vec![reply("Ready."), reply("Got it.")];
    let beta = vec![
        making(&[call(
            "m1",
            "send_message",
            &json!({ "to": "api", "message": "the trait is in src/api.rs" }),
        )]),
        reply("Told api."),
    ];
    let d = team(lead, alpha, beta, PermissionMode::AutoEdit);
    let (records, store, _root) = exec(d, "Start a team.");
    let api = crate::record::read(&store.0, teammates(&records)[0]).unwrap();
    let to_api = messages(&api);
    assert_eq!(to_api.len(), 1);
    assert_eq!(to_api[0].from, "ui");
    assert_eq!(to_api[0].text, "the trait is in src/api.rs");
    let turns = api
        .iter()
        .filter(|record| matches!(record.body, RecordBody::TurnFinished(_)))
        .count();
    assert_eq!(turns, 2);
    let idle: Vec<String> = messages(&records)
        .into_iter()
        .filter(|message| message.idle)
        .map(|message| message.text)
        .collect();
    assert!(idle.contains(&"Got it.".to_owned()), "{idle:?}");
    assert!(idle.contains(&"Told api.".to_owned()), "{idle:?}");
}

#[test]
fn a_message_to_an_unknown_name_fails_listing_the_team() {
    let lead = vec![
        making(&[
            teammate("d1", "alpha", "api", "Message someone."),
            call(
                "m1",
                "send_message",
                &json!({ "to": "db", "message": "hello" }),
            ),
        ]),
        reply("Started."),
        reply("Noted."),
        reply("Noted."),
    ];
    let d = team(
        lead,
        vec![reply("Ready.")],
        Vec::new(),
        PermissionMode::AutoEdit,
    );
    let (records, ..) = exec(d, "Start a team.");
    let failed = records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Error => {
                Some(outcome.result.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(failed, "No teammate is named db; the team is lead, api.");
}

#[test]
fn without_the_setting_delegate_takes_no_name_and_no_team_tool_is_offered() {
    let args = json!({ "agent": "alpha", "name": "api", "task": "Work." }).to_string();
    let mut d = team(
        vec![calls(&[("d1", "delegate", &args)]), reply("No.")],
        Vec::new(),
        Vec::new(),
        PermissionMode::AutoEdit,
    );
    d.session.team = None;
    d.say("Start a team.");
    let requests = d.provider.requests();
    let names: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with("task_") || *name == "send_message")
    );
    let delegate = requests[0]
        .tools
        .iter()
        .find(|tool| tool.name == "delegate")
        .unwrap();
    assert!(
        !delegate.parameters["properties"]
            .as_object()
            .unwrap()
            .contains_key("name")
    );
    let (records, _) = d.records();
    assert!(records.iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolOutcome(outcome) if outcome.result.starts_with("Invalid arguments for \"delegate\"")
    )));
    assert_eq!(teammates(&records), []);
}

#[test]
fn two_teammates_edits_to_one_file_approved_one_after_the_other_keep_both() {
    let edit = |old: &str, new: &str| {
        vec![
            making(&[call("r1", "read", &json!({ "path": "shared.txt" }))]),
            making(&[call(
                "e1",
                "edit",
                &json!({ "path": "shared.txt", "old_string": old, "new_string": new }),
            )]),
            reply("Edited."),
        ]
    };
    let lead = vec![
        making(&[
            teammate("d1", "alpha", "api", "Capitalize one."),
            teammate("d2", "beta", "ui", "Capitalize two."),
        ]),
        reply("Started."),
    ];
    let mut d = team(
        lead,
        edit("one", "ONE"),
        edit("two", "TWO"),
        PermissionMode::Ask,
    );
    let (_sender, commands) = mpsc::channel(8);
    d.session.inbox = Some(commands);
    d.say("Start a team.");
    let (records, _) = d.records();
    approve_in_turn(&mut d, &teammates(&records));
    let shared = checkout(&records).join("shared.txt");
    assert_eq!(fs::read_to_string(shared).unwrap(), "ONE\nTWO\n");
}

#[test]
fn a_whole_file_write_approved_after_another_teammates_change_is_refused_as_changed() {
    let lead = vec![
        making(&[
            teammate("d1", "alpha", "api", "Replace shared.txt."),
            teammate("d2", "beta", "ui", "Capitalize two."),
        ]),
        reply("Started."),
    ];
    let alpha = vec![
        making(&[call("r1", "read", &json!({ "path": "shared.txt" }))]),
        making(&[call(
            "w1",
            "write",
            &json!({ "path": "shared.txt", "content": "replaced\n" }),
        )]),
        reply("Tried."),
    ];
    let beta = vec![
        making(&[call("r1", "read", &json!({ "path": "shared.txt" }))]),
        making(&[call(
            "e1",
            "edit",
            &json!({ "path": "shared.txt", "old_string": "two", "new_string": "TWO" }),
        )]),
        reply("Edited."),
    ];
    let mut d = team(lead, alpha, beta, PermissionMode::Ask);
    let (_sender, commands) = mpsc::channel(8);
    d.session.inbox = Some(commands);
    d.say("Start a team.");
    let (records, _) = d.records();
    let members = teammates(&records);
    // The edit is approved first, then the write that read the file before it.
    approve_in_turn(&mut d, &[members[1], members[0]]);
    let shared = checkout(&records).join("shared.txt");
    assert_eq!(fs::read_to_string(shared).unwrap(), "one\nTWO\n");
    let api = crate::record::read(&d.store.0, members[0]).unwrap();
    assert!(api.iter().any(|record| matches!(
        &record.body,
        RecordBody::ToolOutcome(outcome) if outcome.result.starts_with("shared.txt changed since it was last read")
    )));
}

#[test]
fn applying_ends_the_team_lands_its_work_as_one_undo_and_is_refused_while_one_works() {
    let lead = vec![
        making(&[teammate("d1", "alpha", "api", "Write a.txt.")]),
        reply("Started."),
    ];
    let alpha = vec![
        making(&[call(
            "w1",
            "write",
            &json!({ "path": "a.txt", "content": "made\n" }),
        )]),
        reply("Wrote a.txt."),
    ];
    let mut d = team(lead, alpha, Vec::new(), PermissionMode::AutoEdit);
    d.say("Start a team.");
    let (records, _) = d.records();
    let api = teammates(&records)[0];
    // Not polled yet, so it is still working.
    d.session
        .handle(Inbound::Command(Command::ApplyAgent(api)), None)
        .unwrap();
    assert!(d.session.team_end.is_none());
    run_until(&mut d.session, |session| {
        session.team.as_ref().is_some_and(|membership| {
            Team::lock(&membership.team)
                .members
                .iter()
                .all(|member| member.state == MemberState::Idle)
        })
    });
    d.session
        .handle(Inbound::Command(Command::ApplyAgent(api)), None)
        .unwrap();
    block_on(d.session.end_team_if_asked()).unwrap();
    let repo = d.root.join("repo");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "made\n");
    assert!(d.session.background.is_empty());
    let (records, _) = d.records();
    assert!(records.iter().any(|record| matches!(
        &record.body,
        RecordBody::Error(error) if error.message.starts_with("A teammate is still working")
    )));
    assert!(records.iter().any(|record| matches!(
        &record.body,
        RecordBody::Applied(applied) if applied.label == "the team"
    )));
    d.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert!(!repo.join("a.txt").exists());
}

#[test]
fn after_a_crash_a_resume_shows_teammates_interrupted_their_tasks_pending_and_a_new_one_joins() {
    let lead = vec![
        making(&[
            call("t1", "task_add", &json!({ "text": "Write a.txt" })),
            teammate("d1", "alpha", "api", "Take task 1."),
        ]),
        reply("Started."),
    ];
    let alpha = vec![
        making(&[call(
            "u1",
            "task_update",
            &json!({ "id": 1, "status": "in_progress" }),
        )]),
        vec![Scripted::Silent],
    ];
    let mut d = team(lead, alpha, Vec::new(), PermissionMode::AutoEdit);
    d.say("Start a team.");
    let api = teammates(&d.records().0)[0];
    let store = Arc::clone(&d.store.0);
    run_until(&mut d.session, |_| {
        crate::record::read(&store, api)
            .unwrap()
            .iter()
            .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
    });
    d.session.report_ended().unwrap();
    let id = d.session.writer.session();
    let old = checkout(&d.records().0);
    let Delegation {
        root,
        store,
        session,
        ..
    } = d;
    // A crash: nothing more is written.
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let joining = json!({ "agent": "alpha", "name": "db", "task": "Take task 1." }).to_string();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("d2", "delegate", &joining)]),
        reply("Started db."),
    ]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    let workspace = Workspace::open(&root.join("repo"), &[]).unwrap();
    setup.files = Some(Arc::new(FileTools::new(
        workspace,
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    setup.agents = Agents::discover(&Sources {
        user: Some(&root.join("user")),
        project: &root.join("repo"),
        exclusions: &Exclusions::default(),
        redactor: &Redactor::new(),
    })
    .0;
    setup.models = Arc::new(FakeModels {
        models: vec![(
            "alpha".to_owned(),
            Arc::new(FakeProvider::new(vec![vec![Scripted::Silent]])),
        )],
        ..FakeModels::default()
    });
    setup.mode = PermissionMode::AutoEdit;
    setup.teams = true;
    let mut resumed = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let [report] = &reports(&records)[..] else {
        panic!("one report");
    };
    assert_eq!(report.ending, AgentEnding::Interrupted);
    assert!(
        report
            .text
            .ends_with("Its unfinished tasks are pending again: 1."),
        "{}",
        report.text
    );
    let task = &last_tasks(&records).unwrap().tasks[0];
    assert_eq!(
        (task.status, task.owner.as_deref()),
        (TaskStatus::Pending, None)
    );
    resumed
        .submit("Go on.".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(resumed.run_turn(&CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let joined: Vec<PathBuf> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => delegated.checkout.as_ref(),
            _ => None,
        })
        .map(|checkout| PathBuf::from(&checkout.path))
        .collect();
    assert_eq!(joined, [old.clone(), old]);
    resumed.stop_agents(None);
}
