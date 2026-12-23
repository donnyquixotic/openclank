//! Background agents: an agent without `edit` or `write` runs beside the
//! session, at most six at once, and its report reaches the model at the
//! next step, or starts a turn when none runs.

use std::fs;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::delegate::{Delegation, delegating};
use super::web_fetch::FakeFetcher;
use super::*;
use crate::frontend::{Command, Event, EventKind, PromptAnswer, Submission};
use crate::permissions::{Decision, Rule};
use crate::provider::{ProviderError, UsageSeen};
use crate::record::{
    AgentEnding, AgentReport, Record, SessionId, ShutdownReason, ToolOutcome, ToolStatus, TurnEnd,
};
use crate::session::background::Lasting;
use crate::session::inbox::Inbound;

/// A session whose agents run on their own model, which answers with
/// `agents` in the order they ask, apart from the session's `responses`.
fn background(responses: Vec<Vec<Scripted>>, agents: Vec<Vec<Scripted>>) -> Delegation {
    let agents = Arc::new(FakeProvider::new(agents));
    let models = FakeModels {
        models: vec![("agents".to_owned(), agents)],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    Delegation::with(&[], responses, PermissionMode::Ask, None, models, roles)
}

/// One reply delegating `count` tasks to the explorer.
fn delegating_many(count: usize) -> Vec<Scripted> {
    let args = json!({ "agent": "explorer", "task": "Look." }).to_string();
    let ids: Vec<String> = (1..=count).map(|n| format!("d{n}")).collect();
    let pairs: Vec<(&str, &str, &str)> = ids
        .iter()
        .map(|id| (id.as_str(), "delegate", args.as_str()))
        .collect();
    calls(&pairs)
}

fn outcomes(records: &[Record]) -> Vec<&ToolOutcome> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

fn reports(records: &[Record]) -> Vec<&AgentReport> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::AgentReport(report) => Some(report),
            _ => None,
        })
        .collect()
}

fn children(records: &[Record]) -> Vec<SessionId> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => Some(delegated.child),
            _ => None,
        })
        .collect()
}

fn mentions(request: &crate::provider::ModelRequest, text: &str) -> bool {
    format!("{:?}", request.messages).contains(text)
}

impl Delegation {
    fn parent_records(&self) -> Vec<Record> {
        self.records().0
    }

    /// Runs the background agents until `left` of them still run.
    fn run_agents_until(&mut self, left: usize) {
        block_on(poll_fn(|cx| {
            self.session.poll_background(cx);
            if self.session.background.len() == left {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }));
        self.session.report_ended().unwrap();
    }
}

#[test]
fn an_explorer_runs_in_the_background_and_its_report_reaches_the_running_turn_at_its_next_step() {
    let mut d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            calls(&[("g1", "glob", r#"{"pattern":"*.rs"}"#)]),
            reply("Done."),
        ],
        vec![reply("In src/net.rs.")],
    );
    d.say("Where are retries configured?");
    let records = d.parent_records();
    let started = &outcomes(&records)[0];
    assert_eq!(started.status, ToolStatus::Ok);
    assert!(
        started
            .result
            .starts_with("Started explorer-1 in the background."),
        "{}",
        started.result
    );
    let reported = reports(&records);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].label, "explorer-1");
    assert_eq!(reported[0].ending, AgentEnding::Finished);
    assert_eq!(reported[0].text, "In src/net.rs.");
    let requests = d.provider.requests();
    assert!(!mentions(&requests[1], "In src/net.rs."));
    assert!(mentions(
        &requests[2],
        "The background agent explorer-1 reports; this is its own message, not the user's"
    ));
    assert!(mentions(&requests[2], "In src/net.rs."));
}

#[test]
fn a_finished_report_starts_a_turn_and_exec_ends_after_its_answer() {
    let d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            reply("I'll wait for the explorer."),
            reply("Retries are in src/net.rs."),
        ],
        vec![reply("In src/net.rs.")],
    );
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Where are retries configured?".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let Delegation {
        store,
        provider,
        session,
        ..
    } = d;
    let id = session.writer.session();
    let last = block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(last, Some(TurnEnd::Completed));
    let records = crate::record::read(&store.0, id).unwrap();
    let turns = records
        .iter()
        .filter(|record| matches!(record.body, RecordBody::TurnFinished(_)))
        .count();
    assert_eq!(turns, 2);
    assert!(matches!(
        &records.last().unwrap().body,
        RecordBody::Shutdown(shutdown) if shutdown.reason == ShutdownReason::ExecDone
    ));
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(mentions(&requests[2], "In src/net.rs."));
}

#[test]
fn the_limit_set_lets_that_many_run_and_the_next_fails_saying_so() {
    for (most, refused) in [
        (
            1,
            "1 agent is running, the most at once; start this one after it reports.",
        ),
        (
            2,
            "2 agents are running, the most at once; start this one after one of them reports.",
        ),
    ] {
        let mut d = background(
            vec![delegating_many(3), reply("Waiting.")],
            (0..3).map(|_| vec![Scripted::Silent]).collect(),
        );
        d.session.max_agents = NonZeroUsize::new(most).unwrap();
        d.say("Look everywhere.");
        let records = d.parent_records();
        let results: Vec<&ToolOutcome> = outcomes(&records);
        assert_eq!(results[most - 1].status, ToolStatus::Ok);
        assert_eq!(results[most].result, refused);
        d.session.stop_agents(None);
        d.run_agents_until(0);
    }
}

#[test]
fn six_run_at_once_started_together_and_a_seventh_fails_saying_so() {
    let mut d = background(
        vec![delegating_many(7), reply("Waiting.")],
        // One spare, so a seventh agent would start rather than fail here.
        (0..7).map(|_| vec![Scripted::Silent]).collect(),
    );
    d.say("Look everywhere.");
    let records = d.parent_records();
    let results: Vec<&ToolOutcome> = outcomes(&records);
    for (n, outcome) in results[..6].iter().enumerate() {
        assert_eq!(outcome.status, ToolStatus::Ok);
        let label = format!("Started explorer-{} in the background.", n + 1);
        assert!(outcome.result.starts_with(&label), "{}", outcome.result);
    }
    assert_eq!(results[6].status, ToolStatus::Error);
    assert_eq!(
        results[6].result,
        "6 agents are running, the most at once; start this one after one of them reports."
    );
    assert_eq!(d.session.running(), 6);
    d.session.stop_agents(None);
    d.run_agents_until(0);
    let records = d.parent_records();
    let stopped = reports(&records);
    assert_eq!(stopped.len(), 6);
    assert!(
        stopped
            .iter()
            .all(|report| report.ending == AgentEnding::Stopped)
    );
}

#[test]
fn stopping_one_agent_leaves_the_rest_and_its_report_waits_for_the_next_turn() {
    let mut d = background(
        vec![delegating_many(2), reply("Waiting."), reply("Noted.")],
        (0..2).map(|_| vec![Scripted::Silent]).collect(),
    );
    d.say("Look twice.");
    let first = children(&d.parent_records())[0];
    d.session
        .handle(Inbound::Command(Command::StopAgent(first)), None)
        .unwrap();
    d.run_agents_until(1);
    let records = d.parent_records();
    let stopped = reports(&records);
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0].child, first);
    assert_eq!(stopped[0].ending, AgentEnding::Stopped);
    let waiting = d.session.fold().unwrap();
    assert!(!waiting.report_waiting);
    assert!(waiting.reports_queued);
    d.say("Anything?");
    let requests = d.provider.requests();
    assert!(mentions(
        requests.last().unwrap(),
        "The user stopped the agent before it finished."
    ));
    assert_eq!(d.session.running(), 1);
    d.session
        .handle(Inbound::Command(Command::StopAgents), None)
        .unwrap();
    d.run_agents_until(0);
    assert_eq!(reports(&d.parent_records()).len(), 2);
}

#[test]
fn a_turn_cancel_leaves_the_background_agents_running() {
    let mut d = background(
        vec![delegating("explorer", "Look."), vec![Scripted::Cancel]],
        vec![vec![Scripted::Silent]],
    );
    let finished = d.say("Look.");
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    assert_eq!(d.session.running(), 1);
    d.session.stop_agents(None);
    d.run_agents_until(0);
}

#[test]
fn after_a_crash_resume_reports_a_running_agent_as_interrupted_and_restarts_none() {
    let mut d = background(
        vec![delegating("explorer", "Look."), reply("Waiting.")],
        vec![vec![Scripted::Silent]],
    );
    d.say("Look.");
    let id = d.session.writer.session();
    let Delegation { store, session, .. } = d;
    // A crash: nothing more is written.
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(vec![reply("It didn't finish.")]));
    let mut resumed = Session::resume(
        opened,
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let interrupted = reports(&records);
    assert_eq!(interrupted.len(), 1);
    assert_eq!(interrupted[0].ending, AgentEnding::Interrupted);
    assert_eq!(resumed.running(), 0);
    let conversation = resumed.fold().unwrap();
    assert!(!conversation.report_waiting);
    resumed.submit("And?".to_owned(), InputSource::Tui).unwrap();
    block_on(resumed.run_turn(&CancellationToken::new())).unwrap();
    assert!(mentions(
        &provider.requests()[0],
        "The session ended while this agent ran, so it didn't finish and wasn't restarted."
    ));
}

#[test]
fn a_mode_switch_after_an_agent_starts_does_not_change_what_it_may_do() {
    let gate = Arc::new(AtomicBool::new(false));
    let mut command = vec![Scripted::Gate(Arc::clone(&gate))];
    command.extend(calls(&[("s1", "shell", r#"{"command":"touch made.txt"}"#)]));
    let agents = Arc::new(FakeProvider::new(vec![command, reply("Couldn't.")]));
    let models = FakeModels {
        models: vec![("agents".to_owned(), agents)],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let mut d = Delegation::with(
        &[],
        vec![delegating("explorer", "Make a file."), reply("Waiting.")],
        PermissionMode::Ask,
        Some(backend),
        models,
        roles,
    );
    d.say("Make a file.");
    d.session
        .handle(
            Inbound::Command(Command::SetMode(PermissionMode::Auto)),
            None,
        )
        .unwrap();
    gate.store(true, Ordering::SeqCst);
    d.run_agents_until(0);
    let child = children(&d.parent_records())[0];
    let records = crate::record::read(&d.store.0, child).unwrap();
    let decided = outcomes(&records)[0];
    // Asked, as in ask mode, and refused for want of a front-end; auto
    // would have run it in the sandbox without asking.
    assert!(
        decided
            .result
            .starts_with("Approval required; a headless session cannot ask."),
        "{}",
        decided.result
    );
    assert!(ran.lock().unwrap().is_empty());
}

/// The background agents' sessions, in the order they started.
fn agent_records(d: &Delegation) -> Vec<Vec<Record>> {
    children(&d.parent_records())
        .into_iter()
        .map(|child| crate::record::read(&d.store.0, child).unwrap())
        .collect()
}

fn asked(records: &[Record]) -> Option<Op> {
    records.iter().find_map(|record| match &record.body {
        RecordBody::ApprovalRequested(requested) => Some(requested.op),
        _ => None,
    })
}

#[test]
fn an_answer_reaches_only_the_agent_whose_session_it_names() {
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let build = || calls(&[("s1", "shell", r#"{"command":"make build"}"#)]);
    let agents = Arc::new(FakeProvider::new(vec![build(), build(), reply("Built.")]));
    let models = FakeModels {
        models: vec![("agents".to_owned(), agents)],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let mut d = Delegation::with(
        &[],
        vec![delegating_many(2), reply("Waiting.")],
        PermissionMode::Ask,
        Some(backend),
        models,
        roles,
    );
    let (_sender, commands) = mpsc::channel(8);
    d.session.inbox = Some(commands);
    d.say("Build twice.");
    let sessions = agent_records(&d);
    let (first, second) = (asked(&sessions[0]).unwrap(), asked(&sessions[1]).unwrap());
    // The same operation in both sessions, told apart by the session.
    assert_eq!(first, second);
    let ids = children(&d.parent_records());
    d.session
        .handle(
            Inbound::Command(Command::Answer {
                session: Some(ids[1]),
                op: second,
                answer: PromptAnswer::Yes,
            }),
            None,
        )
        .unwrap();
    // Until one ends or a deadline passes, so an answer that reaches no one
    // fails below instead of waiting forever.
    let deadline = Instant::now() + Duration::from_secs(5);
    block_on(poll_fn(|cx| {
        d.session.poll_background(cx);
        if d.session.background.len() == 1 || Instant::now() > deadline {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }));
    d.session.report_ended().unwrap();
    assert_eq!(*ran.lock().unwrap(), ["make build"]);
    assert_eq!(reports(&d.parent_records())[0].child, ids[1]);
    d.session.stop_agents(None);
    d.run_agents_until(0);
    assert_eq!(ran.lock().unwrap().len(), 1);
}

#[test]
fn yes_for_the_session_to_an_edit_reaches_an_agent_already_running() {
    let gate = Arc::new(AtomicBool::new(false));
    let mut waiting = vec![Scripted::Gate(Arc::clone(&gate))];
    waiting.extend(calls(&[("g1", "glob", r#"{"pattern":"*.rs"}"#)]));
    // Its next step takes the answer.
    let mut d = background(
        vec![delegating("explorer", "Look."), reply("Waiting.")],
        vec![waiting, reply("Done.")],
    );
    d.say("Look.");
    // As an approval in this session does for edits.
    d.session.change_mode(PermissionMode::Allow.into()).unwrap();
    d.session.last(Lasting::Edits).unwrap();
    gate.store(true, Ordering::SeqCst);
    d.run_agents_until(0);
    let modes: Vec<PermissionMode> = agent_records(&d)[0]
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Mode(set) => Some(set.mode),
            _ => None,
        })
        .collect();
    assert_eq!(modes, [PermissionMode::Ask, PermissionMode::Allow]);
}

#[test]
fn an_always_rule_removed_from_its_file_stays_removed_after_the_next_reload() {
    let mut d = background(vec![], vec![]);
    let source = d.root.join("config/rules.toml");
    let rule = Rule::parse(Decision::Allow, "git push", &source).unwrap();
    d.session.last(Lasting::Rules(vec![rule.clone()])).unwrap();
    assert!(d.session.rules.rules().contains(&rule));
    // Removed from the file, as the rules are reloaded at the next turn.
    fs::write(&source, "").unwrap();
    d.session.reload_rules().unwrap();
    assert!(!d.session.rules.rules().contains(&rule));
}

#[test]
fn quitting_with_an_agent_running_stops_it_and_reports_it_interrupted() {
    let mut d = background(
        vec![delegating("explorer", "Look."), reply("Waiting.")],
        vec![vec![Scripted::Silent]],
    );
    d.say("Look.");
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::Quit).unwrap();
    let Delegation { store, session, .. } = d;
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let reported = reports(&records);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].ending, AgentEnding::Interrupted);
}

/// Runs the background agents until `done` says so, or a deadline passes.
fn run_agents_while(d: &mut Delegation, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    block_on(poll_fn(|cx| {
        d.session.poll_background(cx);
        if done() || Instant::now() > deadline {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }));
}

/// An agent answered "always" with `saved` for its one call, `call`, while
/// this session was idle, and runs on; then `saved` is removed from the
/// rules file, and a turn starts here. Returns the session after that turn.
fn always_then_removed(call: Vec<Scripted>, saved: &str) -> Delegation {
    let agents = Arc::new(FakeProvider::new(vec![call, vec![Scripted::Silent]]));
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(&agents))],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let mut d = Delegation::with(
        &[],
        vec![
            delegating("explorer", "Look."),
            reply("Waiting."),
            reply("Ok."),
        ],
        PermissionMode::Ask,
        Some(shell::Backend::default()),
        models,
        roles,
    );
    d.session.fetcher = Some(Arc::new(FakeFetcher::default()));
    let (_sender, commands) = mpsc::channel(8);
    d.session.inbox = Some(commands);
    d.say("Look.");
    let child = children(&d.parent_records())[0];
    let op = asked(&agent_records(&d)[0]).unwrap();
    d.session
        .handle(
            Inbound::Command(Command::AnswerAlways {
                session: Some(child),
                op,
                rules: saved.to_owned(),
            }),
            None,
        )
        .unwrap();
    // It runs on, waiting on its next request.
    run_agents_while(&mut d, || agents.requests().len() == 2);
    assert_eq!(d.session.running(), 1);
    let project = d.session.rule_files.as_ref().unwrap().project().to_owned();
    assert!(fs::read_to_string(&project).unwrap().contains(saved));
    fs::write(&project, "").unwrap();
    d.say("Next.");
    d
}

#[test]
fn a_rule_an_agent_saved_and_you_removed_stays_removed_when_the_next_turn_starts() {
    let d = always_then_removed(
        calls(&[("s1", "shell", r#"{"command":"make build"}"#)]),
        "make build",
    );
    assert!(
        d.session
            .rules
            .rules()
            .iter()
            .all(|rule| rule.to_string() != "make build")
    );
}

#[test]
fn a_host_an_agent_saved_and_you_removed_stays_removed_when_the_next_turn_starts() {
    let d = always_then_removed(
        calls(&[("f1", "web_fetch", r#"{"url":"https://docs.example.com/a"}"#)]),
        "docs.example.com",
    );
    assert!(!d.session.rules.allows_fetch("docs.example.com"));
}

#[test]
fn a_paused_goal_ends_exec_and_stops_the_agent_still_running() {
    use crate::provider::{ProviderError, UsageSeen};
    use crate::record::{Goal, GoalStop};
    let refused = ProviderError::Status {
        code: 400,
        retry_after: None,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    };
    let d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            fake::failing(refused),
            // What a report's turn would ask, were it started.
            reply("Retries are in src/net.rs."),
        ],
        vec![vec![Scripted::Silent]],
    );
    let Delegation {
        store,
        provider,
        session,
        ..
    } = d;
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::SetGoal(Submission {
            text: "Find where retries are configured.".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    assert!(records.iter().any(|record| matches!(
        record.body,
        RecordBody::Goal(Goal::Stopped {
            why: GoalStop::Failed
        })
    )));
    assert_eq!(provider.requests().len(), 2, "no turn after the pause");
    assert!(
        records
            .iter()
            .any(|record| matches!(record.body, RecordBody::Shutdown(_))),
        "the run ended though the agent never finished"
    );
}

#[test]
fn a_paused_goal_holds_a_report_for_your_next_message_without_spinning() {
    use crate::provider::{ProviderError, UsageSeen};
    use crate::record::{Goal, UserInput};
    let refused = ProviderError::Status {
        code: 400,
        retry_after: None,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    };
    let gate = Arc::new(AtomicBool::new(false));
    let mut agent = vec![Scripted::Gate(Arc::clone(&gate))];
    agent.extend(reply("In src/net.rs."));
    let d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            fake::failing(refused),
            reply("Retries are in src/net.rs."),
            reply("met: found"),
        ],
        vec![agent],
    );
    let Delegation {
        store,
        provider,
        session,
        ..
    } = d;
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::SetGoal(Submission {
            text: "Find where retries are configured.".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    // The report comes only once the goal has paused, and you write only
    // once it has come.
    let mut said = Some(sender);
    *session.events.lock().unwrap() = Box::new(move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        match &appended.record.body {
            RecordBody::Goal(Goal::Stopped { .. }) => gate.store(true, Ordering::SeqCst),
            RecordBody::AgentReport(_) => {
                if let Some(sender) = said.take() {
                    let go_on = Command::Submit(Submission {
                        text: "go on".to_owned(),
                        source: InputSource::Tui,
                    });
                    sender.try_send(go_on).unwrap();
                    sender.try_send(Command::Quit).unwrap();
                }
            }
            _ => {}
        }
    });
    let id = session.writer.session();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    let reported = records
        .iter()
        .position(|record| matches!(record.body, RecordBody::AgentReport(_)))
        .unwrap();
    let wrote = records
        .iter()
        .position(|record| {
            matches!(&record.body, RecordBody::UserInput(UserInput { text, .. }) if text == "go on")
        })
        .unwrap();
    assert!(
        !records[reported..wrote]
            .iter()
            .any(|record| matches!(record.body, RecordBody::TurnStarted(_))),
        "the report waited for your message"
    );
    assert_eq!(
        provider.requests().len(),
        2,
        "the run quit before another turn"
    );
}

/// A session over a repository whose explorer runs on `agents`, at
/// $0.0033 a reply and $0.00345 a reply that calls a tool, with `shell`
/// running commands.
fn priced_agents(
    responses: Vec<Vec<Scripted>>,
    agents: &Arc<FakeProvider>,
    shell: Option<shell::Backend>,
) -> Delegation {
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(agents))],
        prices: Some(prices()),
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    Delegation::with(&[], responses, PermissionMode::Ask, shell, models, roles)
}

/// Runs `d`'s session on `command` as `exec` does, its spending limited to
/// `usd`: how its last turn ended, what it recorded and what it sent.
fn exec_within(
    d: Delegation,
    command: Command,
    usd: &str,
    after: impl FnMut(Event) + Send + 'static,
) -> (Option<TurnEnd>, Vec<Record>, usize) {
    let Delegation {
        store,
        provider,
        session,
        ..
    } = d;
    *session.events.lock().unwrap() = Box::new(after);
    let session = session.with_spend_limit(usd.parse().ok());
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(command).unwrap();
    drop(sender);
    let id = session.writer.session();
    let last = block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let records = crate::record::read(&store.0, id).unwrap();
    (last, records, provider.requests().len())
}

fn submitted(text: &str) -> Command {
    Command::Submit(Submission {
        text: text.to_owned(),
        source: InputSource::ExecArg,
    })
}

/// Whether `records` say the run stopped at `usd`, then ended.
fn stopped_at(records: &[Record], usd: &str) -> bool {
    let line = format!(
        "stopped at the ${usd} limit; to go on: openclank exec --continue --max-budget-usd {usd} \"<what to do next>\""
    );
    records.iter().any(|record| {
        matches!(&record.body, RecordBody::Error(error) if error.class == "budget" && error.message == line)
    }) && matches!(
        records.last().map(|record| &record.body),
        Some(RecordBody::Shutdown(_))
    )
}

#[test]
fn a_plain_run_ends_at_its_limit_with_an_agent_that_never_finishes() {
    // Each reply costs $0.0033: the delegating one stays under $0.005, the
    // one that ends the turn reaches it, and nothing more is sent.
    let d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            reply("Waiting for the explorer."),
            reply("Past the limit."),
        ],
        vec![vec![Scripted::Silent]],
    );
    let (last, records, sent) = exec_within(d, submitted("Find it."), "0.005", |_| {});
    assert_eq!((last, sent), (Some(TurnEnd::Error), 2));
    assert!(stopped_at(&records, "0.005"));
}

#[test]
fn an_agents_spending_counts_while_it_runs_and_ends_the_run_at_the_limit() {
    for runs_on in [true, false] {
        // Opened once the session's turn has ended, so the agent spends the
        // last of the limit while the session waits.
        let gate = Arc::new(AtomicBool::new(false));
        let mut first = vec![Scripted::Gate(Arc::clone(&gate))];
        first.extend(calls(&[("s1", "shell", r#"{"command":"ls"}"#)]));
        let agents = Arc::new(FakeProvider::new(vec![first, reply("Past the limit.")]));
        let mut shell = shell::Backend::default();
        shell.runs_on = runs_on.then(Arc::default);
        let d = priced_agents(
            vec![
                delegating("explorer", "List the files."),
                reply("Waiting."),
                reply("Past the limit."),
            ],
            &agents,
            Some(shell),
        );
        let after = move |event: Event| {
            if let EventKind::Record(appended) = &event.kind
                && matches!(appended.record.body, RecordBody::TurnFinished(_))
            {
                gate.store(true, Ordering::SeqCst);
            }
        };
        // $0.00675 before the agent's $0.00345 takes it past $0.009.
        let (last, records, sent) = exec_within(d, submitted("List them."), "0.009", after);
        assert_eq!(last, Some(TurnEnd::Error), "runs on: {runs_on}");
        assert_eq!(sent, 2, "no report's turn");
        assert_eq!(agents.requests().len(), 1, "no agent's next step");
        assert!(stopped_at(&records, "0.009"), "runs on: {runs_on}");
    }
}

#[test]
fn a_retry_is_not_sent_once_an_agent_spent_the_last_of_the_limit_meanwhile() {
    let unavailable = ProviderError::Status {
        code: 503,
        retry_after: None,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    };
    let agents = Arc::new(FakeProvider::new(vec![reply("Found it.")]));
    let d = priced_agents(
        vec![
            delegating("explorer", "Find it."),
            fake::failing(unavailable),
            reply("Past the limit."),
        ],
        &agents,
        None,
    );
    // $0.00345, then the agent's $0.0033 passes $0.006 before the retry.
    let (last, records, sent) = exec_within(d, submitted("Find it."), "0.006", |_| {});
    assert_eq!((last, sent), (Some(TurnEnd::Error), 2));
    assert!(stopped_at(&records, "0.006"));
    // The limit, not the endpoint, ended the request.
    let failed: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::RequestOutcome(outcome) => outcome.error.as_ref().map(|error| error.class),
            _ => None,
        })
        .collect();
    assert_eq!(failed, [crate::record::ErrorClass::Retryable]);
}

#[test]
fn a_goal_run_stops_at_its_limit_with_an_agent_still_running() {
    let d = background(
        vec![
            delegating("explorer", "Find where retries are configured."),
            reply("Waiting for the explorer."),
            reply("met: unreachable"),
        ],
        vec![vec![Scripted::Silent]],
    );
    let goal = Command::SetGoal(Submission {
        text: "Find where retries are configured.".to_owned(),
        source: InputSource::ExecArg,
    });
    let (last, records, sent) = exec_within(d, goal, "0.005", |_| {});
    assert_eq!((last, sent), (Some(TurnEnd::Error), 2));
    assert!(stopped_at(&records, "0.005"));
    assert!(records.iter().any(|record| matches!(
        &record.body,
        RecordBody::Goal(crate::record::Goal::Stopped {
            why: crate::record::GoalStop::Limit { usd }
        }) if usd.to_string() == "0.005"
    )));
}
