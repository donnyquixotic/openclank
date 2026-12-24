//! Turning the sandbox off and on by switching the mode: what the backend,
//! the event and the record each say, in that order, and what a command the
//! sandbox can't take does.

use std::sync::atomic::{AtomicBool, Ordering};

use super::super::delegate::{Delegation, delegating};
use super::*;
use crate::record::SessionId;
use crate::session::background::Lasting;
use crate::session::inbox::Inbound;

const UNAVAILABLE: &str = "sandbox unavailable: bubblewrap isn't installed";

/// A backend whose sandbox can't start, for the reason `why`.
fn unavailable(why: &str) -> Backend {
    Backend {
        auto: Err(why.to_owned()),
        ..Backend::default()
    }
}

/// Runs `commands` after `before`, from ask mode, with nothing to answer.
fn switched(before: &[Command], commands: &[&str], backend: Backend) -> Ran {
    turn_with(
        &Project::new(""),
        PermissionMode::Ask,
        Ending::Interactive,
        commands,
        Vec::new(),
        before,
        &|| {},
        backend,
    )
}

impl Ran {
    fn modes(&self) -> Vec<PermissionMode> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::Mode(set) => Some(set.mode),
                _ => None,
            })
            .collect()
    }

    fn refusals(&self) -> Vec<&str> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::Error(error) if error.class == "mode" => Some(error.message.as_str()),
                _ => None,
            })
            .collect()
    }
}

fn auto_runs(events: &[Event]) -> Vec<(SessionId, AutoRuns)> {
    events
        .iter()
        .filter_map(|event| match event.kind {
            EventKind::AutoRuns(runs) => Some((event.session, runs)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_command_the_sandbox_cant_take_is_refused_with_why_and_asks_nothing() {
    let project = Project::new("allow = [\"npm install\"]\n");
    for (why, told) in [
        (UNAVAILABLE, format!("Not run: {UNAVAILABLE}")),
        (
            "Not run: the sandbox can't protect `x`.",
            "Not run: the sandbox can't protect `x`.".to_owned(),
        ),
    ] {
        let ran = turn_with(
            &project,
            PermissionMode::Auto,
            Ending::Interactive,
            &["ls", "make", &outside("make"), &outside("npm install")],
            Vec::new(),
            &[],
            &|| {},
            unavailable(why),
        );
        assert_eq!(ran.commands, Vec::<String>::new());
        assert_eq!(ran.prompts(), Vec::<Vec<String>>::new());
        assert_eq!(ran.intended(), []);
        assert_eq!(ran.refusals(), Vec::<&str>::new());
        let outcomes = ran.outcomes();
        assert_eq!(outcomes.len(), 4);
        for outcome in outcomes {
            assert_eq!(outcome.status, ToolStatus::Error);
            assert_eq!(outcome.result, told);
        }
    }
}

#[test]
fn a_refused_switch_back_to_auto_changes_nothing() {
    let ran = switched(
        &[
            Command::AutoWithoutSandbox,
            Command::SetMode(PermissionMode::Auto),
        ],
        &["make"],
        unavailable(UNAVAILABLE),
    );
    assert_eq!(ran.refusals(), [UNAVAILABLE]);
    assert_eq!(ran.modes(), [PermissionMode::Ask, PermissionMode::Auto]);
    let told: Vec<_> = auto_runs(&ran.events)
        .iter()
        .map(|(_, runs)| *runs)
        .collect();
    assert_eq!(told, [AutoRuns::Unsandboxed]);
    assert_eq!(ran.placed, [Sandbox::Outside]);
}

#[test]
fn a_switch_to_auto_without_the_sandbox_is_told_once_until_you_leave_it() {
    let off = Command::AutoWithoutSandbox;
    let ran = switched(
        &[
            off.clone(),
            off.clone(),
            Command::SetMode(PermissionMode::Ask),
            off,
        ],
        &["make"],
        Backend::default(),
    );
    assert_eq!(
        ran.modes(),
        [
            PermissionMode::Ask,
            PermissionMode::Auto,
            PermissionMode::Ask,
            PermissionMode::Auto,
        ]
    );
    assert_eq!(auto_runs(&ran.events).len(), 3);
    assert_eq!(ran.placed, [Sandbox::Outside]);
}

#[test]
fn leaving_auto_for_another_mode_is_never_refused_and_turns_the_sandbox_on() {
    for mode in [
        PermissionMode::Read,
        PermissionMode::Ask,
        PermissionMode::Allow,
    ] {
        let backend = unavailable(UNAVAILABLE);
        let last = Arc::clone(&backend.switched);
        let ran = switched(
            &[Command::AutoWithoutSandbox, Command::SetMode(mode)],
            &[],
            backend,
        );
        assert_eq!(ran.refusals(), Vec::<&str>::new());
        assert_eq!(ran.modes().last(), Some(&mode));
        assert_eq!(*last.lock().unwrap(), Some(mode.into()));
    }
}

/// Every sequence of four switches: what the events last said of auto is,
/// at each event, where the backend runs the next command in auto, and the
/// command after them runs there.
#[test]
fn the_events_always_say_where_the_next_command_runs() {
    let steps = [
        Command::AutoWithoutSandbox,
        Command::SetMode(PermissionMode::Auto),
        Command::SetMode(PermissionMode::Ask),
        Command::SetNetwork(true),
        Command::SetNetwork(false),
    ];
    for sequence in 0..steps.len().pow(4) {
        let taken: Vec<&Command> = (0..4)
            .map(|place| &steps[sequence / steps.len().pow(place) % steps.len()])
            .collect();
        let backend = Arc::new(Backend::default());
        let provider = Arc::new(FakeProvider::new(vec![
            calls(&[("c0", "shell", r#"{"command":"ls"}"#)]),
            reply("done"),
        ]));
        let project = Project::new("");
        let mut setup = setup(provider, &PLAIN);
        setup.files = Some(Arc::new(FileTools::new(
            workspace(&project.scratch),
            None,
            &crate::permissions::Exclusions::default(),
            Arc::default(),
        )));
        setup.shell = Some(Arc::clone(&backend) as Arc<dyn CommandBackend>);
        let shown = Arc::new(Mutex::new((PermissionMode::Ask, AutoRuns::Sandboxed)));
        let (seen, runs_in) = (Arc::clone(&shown), Arc::clone(&backend));
        let sink = move |event: Event| {
            let mut shown = seen.lock().unwrap();
            match &event.kind {
                EventKind::AutoRuns(runs) => shown.1 = *runs,
                EventKind::Record(appended) => {
                    if let RecordBody::Mode(set) = &appended.record.body {
                        shown.0 = set.mode;
                    }
                }
                _ => {}
            }
            if shown.0 == PermissionMode::Auto {
                assert_eq!(runs_in.auto(), Ok(shown.1));
            }
        };
        let store = Store::new();
        let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
        for command in &taken {
            session
                .handle(Inbound::Command((*command).clone()), None)
                .unwrap();
        }
        session.submit("go".to_owned(), InputSource::Tui).unwrap();
        block_on(session.run_turn(&CancellationToken::new())).unwrap();
        let placed = match *shown.lock().unwrap() {
            (PermissionMode::Auto, AutoRuns::Sandboxed) => Sandbox::Sandboxed,
            (PermissionMode::Auto, AutoRuns::SandboxedWithNetwork) => Sandbox::SandboxedWithNetwork,
            _ => Sandbox::Outside,
        };
        assert_eq!(*backend.placed.lock().unwrap(), [placed], "{taken:?}");
    }
}

#[test]
fn the_network_turned_on_while_the_sandbox_is_off_is_on_once_its_back() {
    let ran = switched(
        &[
            Command::AutoWithoutSandbox,
            Command::SetNetwork(true),
            Command::SetMode(PermissionMode::Auto),
        ],
        &["make"],
        Backend::default(),
    );
    let told: Vec<_> = auto_runs(&ran.events)
        .iter()
        .map(|(_, runs)| *runs)
        .collect();
    assert_eq!(
        told,
        [
            AutoRuns::Unsandboxed,
            AutoRuns::Unsandboxed,
            AutoRuns::SandboxedWithNetwork
        ]
    );
    assert_eq!(ran.placed, [Sandbox::SandboxedWithNetwork]);
    // Auto to auto is recorded, since the sandbox came back on.
    assert_eq!(
        ran.modes(),
        [
            PermissionMode::Ask,
            PermissionMode::Auto,
            PermissionMode::Auto
        ]
    );
}

#[test]
fn yes_for_this_session_to_an_edit_after_the_sandbox_went_off_turns_it_on() {
    let project = Project::new("");
    let edit = r#"{"path":"a.txt","content":"one\n"}"#;
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("w1", "write", edit)]),
        reply("done"),
    ]));
    let backend = Backend::default();
    let last = Arc::clone(&backend.switched);
    let mut setup = setup(provider, &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        workspace(&project.scratch),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup.shell = Some(Arc::new(backend));
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => {
                sender.try_send(Command::AutoWithoutSandbox).unwrap();
                sender
                    .try_send(Command::Answer {
                        session: None,
                        op: requested.op,
                        answer: PromptAnswer::ForSession,
                    })
                    .unwrap();
            }
            RecordBody::TurnFinished(_) => sender.try_send(Command::Quit).unwrap(),
            _ => {}
        }
    };
    let store = Store::new();
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let modes: Vec<PermissionMode> = files::bodies_of(&store)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Mode(set) => Some(set.mode),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes,
        [
            PermissionMode::Ask,
            PermissionMode::Auto,
            PermissionMode::Allow
        ]
    );
    assert_eq!(*last.lock().unwrap(), Some(PermissionMode::Allow.into()));
}

/// A session in `mode` that started an agent, which makes its shell call
/// `make` once the gate returned opens.
fn with_an_agent(mode: PermissionMode, backend: Backend) -> (Delegation, Arc<AtomicBool>) {
    let gate = Arc::new(AtomicBool::new(false));
    let mut waiting = vec![Scripted::Gate(Arc::clone(&gate))];
    waiting.extend(calls(&[("s1", "shell", r#"{"command":"make"}"#)]));
    let agents = Arc::new(FakeProvider::new(vec![waiting, reply("Made.")]));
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
        vec![delegating("explorer", "Make it."), reply("Waiting.")],
        mode,
        Some(backend),
        models,
        roles,
    );
    d.say("Make it.");
    (d, gate)
}

fn agent_bodies(d: &Delegation) -> Vec<RecordBody> {
    let (parent, _) = d.records();
    let child = parent
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => Some(delegated.child),
            _ => None,
        })
        .unwrap();
    crate::record::read(&d.store.0, child)
        .unwrap()
        .into_iter()
        .map(|record| record.body)
        .collect()
}

#[test]
fn an_agent_in_auto_runs_its_next_command_where_the_sessions_sandbox_stands() {
    for (backend, placed) in [
        (Backend::default(), Some(Sandbox::Sandboxed)),
        (unavailable(UNAVAILABLE), None),
    ] {
        let (ran, placed_in) = (Arc::clone(&backend.ran), Arc::clone(&backend.placed));
        *backend.switched.lock().unwrap() = Some(ModeChoice::AutoWithoutSandbox);
        let (mut d, gate) = with_an_agent(PermissionMode::Auto, backend);
        d.session
            .handle(
                Inbound::Command(Command::SetMode(PermissionMode::Ask)),
                None,
            )
            .unwrap();
        gate.store(true, Ordering::SeqCst);
        d.finish_agents();
        assert_eq!(placed_in.lock().unwrap().first().copied(), placed);
        assert_eq!(ran.lock().unwrap().len(), usize::from(placed.is_some()));
        let refused = agent_bodies(&d).into_iter().find_map(|body| match body {
            RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Error => {
                Some(outcome.result)
            }
            _ => None,
        });
        let told = placed.is_none().then(|| format!("Not run: {UNAVAILABLE}"));
        assert_eq!(refused, told);
    }
}

#[test]
fn an_agents_own_mode_change_moves_neither_the_sandbox_nor_what_the_interface_shows() {
    let backend = Backend::default();
    let last = Arc::clone(&backend.switched);
    let (mut d, gate) = with_an_agent(PermissionMode::Ask, backend);
    d.session
        .handle(Inbound::Command(Command::AutoWithoutSandbox), None)
        .unwrap();
    // As a yes for this session to an edit in another thread does.
    d.session.last(Lasting::Edits).unwrap();
    gate.store(true, Ordering::SeqCst);
    d.finish_agents();
    let allowed = agent_bodies(&d)
        .iter()
        .any(|body| matches!(body, RecordBody::Mode(set) if set.mode == PermissionMode::Allow));
    assert!(allowed, "the agent's mode changed");
    assert_eq!(*last.lock().unwrap(), Some(ModeChoice::AutoWithoutSandbox));
    let main = d.session.id();
    assert_eq!(
        auto_runs(&d.events.lock().unwrap()),
        [(main, AutoRuns::Unsandboxed)]
    );
}

#[test]
fn only_the_session_you_talk_to_tells_the_interface_of_the_network() {
    for agent in [false, true] {
        let backend = Arc::new(Backend::default());
        let mut h = harness(Vec::new());
        h.session.shell = Some(Arc::clone(&backend) as _);
        h.session.parent = agent.then(|| ChildOf {
            parent: SessionId::generate(),
            op: Seq(1),
        });
        h.session.set_network(true);
        assert_eq!(backend.auto(), Ok(AutoRuns::SandboxedWithNetwork));
        let told = auto_runs(&h.events.lock().unwrap()).len();
        assert_eq!(told, usize::from(!agent), "agent: {agent}");
    }
}
