//! Background commands: a `shell` call with `background` returns at once
//! while its command runs on, `read_output` reads it meanwhile, and it ends
//! when it exits, is stopped, or its thread ends.

use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::delegate::{Delegation, delegating};
use super::*;
use crate::frontend::{Command, EventKind, Submission};
use crate::record::{BackgroundCommandEnded, CommandEnding, Exit, Op, Sandbox, ShutdownReason};
use crate::session::inbox::Inbound;

/// A session in full-auto whose commands run on, and what drives them.
struct Running {
    d: Delegation,
    /// The code every command exits with once the test sets it.
    exit: Arc<Mutex<Option<i32>>>,
    /// Where each command ran.
    placed: Arc<Mutex<Vec<Sandbox>>>,
    /// The agents' own model.
    agents: Arc<FakeProvider>,
}

/// A session in full-auto answering `responses`, whose commands print
/// `printed` and run on.
fn running(responses: Vec<Vec<Scripted>>, printed: &str) -> Running {
    let exit = Arc::default();
    let mut backend = shell::Backend::default();
    backend.output = printed.as_bytes().to_vec();
    backend.runs_on = Some(Arc::clone(&exit));
    let placed = Arc::clone(&backend.placed);
    let agents = Arc::new(FakeProvider::new(Vec::new()));
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(&agents))],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let d = Delegation::with(
        &[],
        responses,
        PermissionMode::FullAuto,
        Some(backend),
        models,
        roles,
    );
    Running {
        d,
        exit,
        placed,
        agents,
    }
}

/// A reply starting `command` in the background.
fn starting(command: &str) -> Vec<Scripted> {
    let args = json!({ "command": command, "background": true }).to_string();
    calls(&[("s1", "shell", &args)])
}

/// The `shell` call of `records`.
fn started(records: &[Record]) -> Op {
    records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ToolIntent(intent) if intent.tool == "shell" => Some(intent.op),
            _ => None,
        })
        .unwrap()
}

fn ends(records: &[Record]) -> Vec<&BackgroundCommandEnded> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::BackgroundCommandEnded(ended) => Some(ended),
            _ => None,
        })
        .collect()
}

fn result_of<'a>(records: &'a [Record], tool: &str) -> &'a str {
    let op = records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::ToolIntent(intent) if intent.tool == tool => Some(intent.op),
            _ => None,
        })
        .unwrap();
    records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == op => Some(outcome.result.as_str()),
            _ => None,
        })
        .unwrap()
}

impl Delegation {
    /// Polls the background commands until `done` says so.
    fn poll_until(&mut self, mut done: impl FnMut(&Session) -> bool) {
        block_on(poll_fn(|cx| {
            self.session.poll_background(cx);
            if done(&self.session) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }));
    }

    /// Polls until the command `op` printed something.
    fn wait_for_output(&mut self, op: Op) {
        self.poll_until(|session| {
            session
                .command_output(op)
                .is_some_and(|text| !text.is_empty())
        });
    }

    /// Polls until no background command runs, without recording their ends.
    fn wait_for_ends(&mut self) {
        self.poll_until(|session| session.commands.is_empty());
    }
}

#[test]
fn a_background_command_returns_at_once_runs_as_decided_and_read_output_reads_it_so_far() {
    let Running { mut d, placed, .. } = running(
        vec![starting("npm run dev"), reply("Started it.")],
        "ready on :3000\n",
    );
    let finished = d.say("Start the server.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    let records = d.records().0;
    let op = started(&records);
    assert!(
        result_of(&records, "shell")
            .starts_with(&format!("Started command-{op} in the background.")),
        "{}",
        result_of(&records, "shell")
    );
    d.wait_for_output(op);
    // Decided as the same command in the foreground: full-auto's sandbox.
    // Its thread notes where it ran before it prints.
    assert_eq!(*placed.lock().unwrap(), [Sandbox::Sandboxed]);
    // The front-end gets it as it arrives.
    let passed: String = d
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::CommandOutput { op: of, text } if *of == op => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(passed, "ready on :3000\n");
    let read = json!({ "id": op.0 }).to_string();
    d.provider.then(calls(&[("r1", "read_output", &read)]));
    d.provider.then(reply("It's up."));
    d.say("Is it up?");
    let records = d.records().0;
    assert!(result_of(&records, "read_output").contains("ready on :3000"));
    assert_eq!(ends(&records), Vec::<&BackgroundCommandEnded>::new());
}

#[test]
fn ctrl_c_on_the_turn_leaves_it_running() {
    let Running { mut d, .. } = running(vec![starting("npm run dev"), vec![Scripted::Cancel]], "");
    assert_eq!(d.say("Start the server.").reason, TurnEnd::Cancelled);
    assert_eq!(d.session.commands.len(), 1);
}

#[test]
fn one_that_exits_by_itself_reaches_the_next_step_with_its_output_saved_whole() {
    let Running { mut d, exit, .. } =
        running(vec![starting("make watch"), reply("Watching.")], "built\n");
    d.say("Watch the build.");
    *exit.lock().unwrap() = Some(2);
    d.wait_for_ends();
    d.session.report_ended().unwrap();
    let records = d.records().0;
    let op = started(&records);
    let [end] = ends(&records)[..] else {
        panic!("{:?}", ends(&records));
    };
    assert_eq!(end.ending, CommandEnding::Exited);
    assert_eq!(end.exit, Some(Exit::Code(2)));
    assert_eq!(
        end.text,
        format!(
            "The background command command-{op} `make watch` ended. Exit code 2. It ran in the sandbox. read_output with id {op} reads its output."
        )
    );
    let read = json!({ "id": op.0 }).to_string();
    d.provider.then(calls(&[("r1", "read_output", &read)]));
    d.provider.then(reply("It failed."));
    d.say("And?");
    let requests = d.provider.requests();
    assert!(format!("{:?}", requests[2].messages).contains("Exit code 2."));
    assert!(result_of(&d.records().0, "read_output").contains("built"));
}

#[test]
fn its_last_output_reaches_the_front_end_when_it_exits_before_the_next_poll() {
    let Running { mut d, exit, .. } =
        running(vec![starting("make"), reply("Building.")], "error: boom\n");
    *exit.lock().unwrap() = Some(1);
    d.say("Build.");
    d.wait_for_ends();
    let passed: String = d
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::CommandOutput { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(passed, "error: boom\n");
}

#[test]
fn one_that_exits_while_the_session_is_idle_starts_a_turn_of_its_own() {
    let Running { d, exit, .. } = running(
        vec![
            starting("make watch"),
            reply("Watching."),
            reply("The watch failed."),
        ],
        "",
    );
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Watch the build.".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    let Delegation {
        store,
        provider,
        session,
        ..
    } = d;
    let id = session.writer.session();
    let turns = |store: &Store| {
        crate::record::read(&store.0, id)
            .unwrap()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::TurnFinished(_)))
            .count()
    };
    let mut run = pin!(session.run(commands, Ending::Interactive, CancellationToken::new()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut watchdog = None;
    // Polled only when the session's own wakers fire, and once by a
    // watchdog at the deadline.
    block_on(poll_fn(|cx| {
        assert!(Instant::now() < deadline, "the exit started no turn");
        let waker = cx.waker().clone();
        watchdog.get_or_insert_with(|| {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(10));
                waker.wake();
            })
        });
        if let Poll::Ready(ended) = run.as_mut().poll(cx) {
            return Poll::Ready(ended);
        }
        // Once the first turn is over, the command exits; once its end
        // started a turn, you quit.
        match turns(&store) {
            1 => *exit.lock().unwrap() = Some(2),
            2 => sender.try_send(Command::Quit).unwrap_or_default(),
            _ => {}
        }
        Poll::Pending
    }))
    .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(format!("{:?}", requests[2].messages).contains("Exit code 2."));
}

#[test]
fn stop_command_stops_it_and_a_command_you_stop_starts_no_turn() {
    let Running { mut d, .. } = running(vec![starting("npm run dev"), reply("Started.")], "");
    d.say("Start the server.");
    let op = started(&d.records().0);
    let stop = json!({ "id": op.0 }).to_string();
    d.provider.then(calls(&[("x1", "stop_command", &stop)]));
    d.provider.then(reply("Stopped."));
    d.say("Stop it.");
    let records = d.records().0;
    assert!(result_of(&records, "stop_command").starts_with(&format!("Stopped command-{op}")));
    let [end] = ends(&records)[..] else {
        panic!("{:?}", ends(&records));
    };
    assert_eq!((end.ending, end.exit), (CommandEnding::Stopped, None));
    // `x` in /tasks, for a second one.
    d.provider.then(starting("npm run dev"));
    d.provider.then(reply("Again."));
    d.say("Start it again.");
    let again = started(&d.records().0[records.len()..]);
    d.session
        .handle(
            Inbound::Command(Command::StopCommand {
                session: None,
                op: again,
            }),
            None,
        )
        .unwrap();
    d.wait_for_ends();
    d.session.report_ended().unwrap();
    assert_eq!(ends(&d.records().0)[1].ending, CommandEnding::Stopped);
    assert!(!d.session.fold().unwrap().report_waiting);
}

#[test]
fn another_threads_id_is_refused_and_the_command_runs_on() {
    let Running { mut d, agents, .. } =
        running(vec![starting("npm run dev"), reply("Started.")], "");
    d.say("Start the server.");
    let op = started(&d.records().0);
    let stop = json!({ "id": op.0 }).to_string();
    agents.then(calls(&[("x1", "stop_command", &stop)]));
    agents.then(reply("It isn't mine."));
    d.provider.then(delegating("explorer", "Stop the server."));
    d.provider.then(reply("Asked."));
    d.say("Have the explorer stop it.");
    d.finish_agents();
    let child = d.records().1;
    assert_eq!(
        result_of(&child, "stop_command"),
        format!("No background command with id {op} runs in this thread.")
    );
    assert_eq!(d.session.commands.len(), 1);
}

#[test]
fn an_agents_command_stops_when_the_agent_ends() {
    let Running { mut d, agents, .. } = running(
        vec![
            delegating("explorer", "Run the tests on change."),
            reply("Delegated."),
        ],
        "",
    );
    agents.then(starting("make watch"));
    agents.then(reply("Watched."));
    d.say("Watch the tests.");
    d.finish_agents();
    let child = d.records().1;
    let [end] = ends(&child)[..] else {
        panic!("{:?}", ends(&child));
    };
    assert_eq!(end.ending, CommandEnding::Stopped);
    assert_eq!(ends(&d.records().0), Vec::<&BackgroundCommandEnded>::new());
}

#[test]
fn a_quit_stops_every_command_and_records_each_stopped() {
    let Running { mut d, .. } = running(vec![starting("npm run dev"), reply("Started.")], "");
    d.say("Start the server.");
    block_on(d.session.stop_background()).unwrap();
    assert!(d.session.commands.is_empty());
    let records = d.records().0;
    assert_eq!(ends(&records)[0].ending, CommandEnding::Stopped);
}

#[test]
fn exec_ends_with_no_command_left_running() {
    let Running { d, .. } = running(vec![starting("npm run dev"), reply("Started.")], "");
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Start the server.".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let Delegation { store, session, .. } = d;
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    assert_eq!(ends(&records)[0].ending, CommandEnding::Stopped);
    assert!(matches!(
        &records.last().unwrap().body,
        RecordBody::Shutdown(shutdown) if shutdown.reason == ShutdownReason::ExecDone
    ));
}

/// Resumes `d`'s session, after its end as `end` leaves it, on a model
/// answering `responses`; the resumed session and its model.
fn resumed(
    d: Delegation,
    end: impl FnOnce(&mut Session),
    responses: Vec<Vec<Scripted>>,
) -> (Session, Store, Arc<FakeProvider>) {
    let Delegation {
        store, mut session, ..
    } = d;
    let id = session.writer.session();
    end(&mut session);
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(responses));
    let setup = setup(Arc::clone(&provider), &PLAIN);
    let resumed = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    (resumed, store, provider)
}

#[test]
fn after_a_kill_a_resume_shows_it_interrupted_restarts_nothing_and_tells_the_model() {
    let Running { mut d, exit, .. } = running(
        vec![
            starting("npm run dev"),
            starting("make"),
            reply("Started both."),
        ],
        "",
    );
    d.say("Start them.");
    let records = d.records().0;
    let first = started(&records);
    let (mut session, store, provider) = resumed(d, |_| {}, vec![reply("I'll check the server.")]);
    // The killed session's command thread runs in this process; end it.
    *exit.lock().unwrap() = Some(0);
    let records = crate::record::read(&store.0, session.writer.session()).unwrap();
    let interrupted: Vec<_> = ends(&records)
        .into_iter()
        .filter(|end| end.ending == CommandEnding::Interrupted)
        .collect();
    assert_eq!(interrupted.len(), 2);
    assert_eq!(interrupted[0].op, first);
    assert!(interrupted[0].text.contains("may still be running"));
    assert!(session.commands.is_empty());
    session
        .submit("Is it up?".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let told = format!("{:?}", provider.requests()[0].messages);
    assert!(told.contains("may still be running"), "{told}");
}

#[test]
fn after_a_quit_a_resume_shows_it_stopped_and_one_that_exited_shows_its_exit() {
    let Running { mut d, exit, .. } = running(vec![starting("make"), reply("Started.")], "");
    d.say("Build.");
    *exit.lock().unwrap() = Some(1);
    d.wait_for_ends();
    d.session.report_ended().unwrap();
    *exit.lock().unwrap() = None;
    d.provider.then(starting("npm run dev"));
    d.provider.then(reply("Started."));
    d.say("Serve.");
    let (_, store, _) = resumed(
        d,
        |session| block_on(session.stop_background()).unwrap(),
        Vec::new(),
    );
    let id = crate::record::list(&store.0).unwrap()[0].id;
    let records = crate::record::read(&store.0, id).unwrap();
    let endings: Vec<_> = ends(&records)
        .iter()
        .map(|end| (end.ending, end.exit))
        .collect();
    assert_eq!(
        endings,
        [
            (CommandEnding::Exited, Some(Exit::Code(1))),
            (CommandEnding::Stopped, None)
        ]
    );
}

#[test]
fn after_a_crash_between_its_start_and_its_outcome_a_resume_shows_it_interrupted() {
    let Running { mut d, .. } = running(Vec::new(), "");
    let op = d.session.writer.next_seq();
    let args = json!({ "command": "npm run dev", "background": true });
    d.session
        .append_synced(RecordBody::ToolIntent(crate::record::ToolIntent {
            op,
            tool: "shell".to_owned(),
            args: args.as_object().unwrap().clone(),
            sandbox: Some(Sandbox::Sandboxed),
        }))
        .unwrap();
    let (session, store, _) = resumed(d, |_| {}, Vec::new());
    let records = crate::record::read(&store.0, session.writer.session()).unwrap();
    let [end] = ends(&records)[..] else {
        panic!("{:?}", ends(&records));
    };
    assert_eq!((end.op, end.ending), (op, CommandEnding::Interrupted));
}

#[test]
fn after_a_crash_an_agents_command_with_no_end_is_named_in_its_report() {
    let Running {
        mut d,
        agents,
        exit,
        ..
    } = running(
        vec![delegating("explorer", "Serve it."), reply("Delegated.")],
        "",
    );
    agents.then(starting("npm run dev"));
    agents.then(vec![Scripted::Silent]);
    d.say("Have the explorer serve it.");
    let store = d.store.0.clone();
    d.poll_until(|session| {
        let parent = crate::record::read(&store, session.writer.session()).unwrap();
        let child = parent.iter().find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => Some(delegated.child),
            _ => None,
        });
        child.is_some_and(|child| {
            let records = crate::record::read(&store, child).unwrap();
            records
                .iter()
                .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
        })
    });
    let (session, store, _) = resumed(d, |_| {}, Vec::new());
    // The crashed agent's command thread runs in this process; end it.
    *exit.lock().unwrap() = Some(0);
    let records = crate::record::read(&store.0, session.writer.session()).unwrap();
    let report = records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::AgentReport(report) => Some(report.text.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(
        report.contains("may still be running: command-") && report.contains("`npm run dev`"),
        "{report}"
    );
}

#[test]
fn after_a_crash_a_foreground_agents_command_with_no_end_is_named_in_its_call() {
    // Without a commit, a writer runs in the foreground.
    let Running {
        mut d,
        agents,
        exit,
        ..
    } = running(
        vec![delegating("worker", "Serve it."), reply("Delegated.")],
        "",
    );
    agents.then(starting("npm run dev"));
    agents.then(vec![Scripted::Silent]);
    let store = d.store.0.clone();
    let id = d.session.writer.session();
    d.session
        .submit("Have the worker serve it.".to_owned(), InputSource::Tui)
        .unwrap();
    {
        let cancel = CancellationToken::new();
        let mut turn = pin!(d.session.run_turn(&cancel));
        block_on(poll_fn(|cx| {
            // The crash comes once the agent's command started.
            let started = crate::record::read(&store, id)
                .unwrap()
                .iter()
                .find_map(|record| match &record.body {
                    RecordBody::Delegated(delegated) => Some(delegated.child),
                    _ => None,
                })
                .is_some_and(|child| {
                    crate::record::read(&store, child)
                        .unwrap()
                        .iter()
                        .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
                });
            if started {
                return Poll::Ready(());
            }
            assert!(turn.as_mut().poll(cx).is_pending());
            cx.waker().wake_by_ref();
            Poll::Pending
        }));
    }
    let (session, store, _) = resumed(d, |_| {}, Vec::new());
    *exit.lock().unwrap() = Some(0);
    let records = crate::record::read(&store.0, session.writer.session()).unwrap();
    let delegation = result_of(&records, "delegate");
    assert!(
        delegation.contains("may still be running: command-")
            && delegation.contains("`npm run dev`"),
        "{delegation}"
    );
}
