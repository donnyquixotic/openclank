//! `/plan`: planning runs in read mode, and accepting the plan brings
//! back the mode from before and starts the work, from the whole
//! conversation or from the plan alone.

use super::*;
use crate::frontend::{Command, ModelRole, Submission};
use crate::permissions::ModeChoice;
use crate::record::{Binding, Compacted, InputSource, ModeSet, PermissionMode, UserInput};
use crate::session::inbox::Inbound;

fn send(h: &mut Harness, command: Command) {
    h.session.handle(Inbound::Command(command), None).unwrap();
}

fn run(h: &mut Harness) -> TurnFinished {
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap()
}

/// A session that planned "add x" and was answered with a plan.
fn planned() -> Harness {
    let mut h = harness(vec![reply("1. Add x to lib.rs."), reply("Done.")]);
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    assert_eq!(h.session.mode(), PermissionMode::Read);
    run(&mut h);
    h
}

fn texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn errors(h: &Harness) -> Vec<String> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) => Some(error.message),
            _ => None,
        })
        .collect()
}

#[test]
fn accepting_brings_back_the_mode_and_starts_the_work_from_the_conversation() {
    let mut h = planned();
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.session.mode(), PermissionMode::Ask);
    run(&mut h);
    let requests = h.provider.requests();
    assert_eq!(
        texts(&requests[1].messages),
        [
            "Plan: add x",
            "1. Add x to lib.rs.",
            "The plan is accepted, and the session is back in the mode it was in before planning. Implement it now."
        ]
    );
}

#[test]
fn accepting_with_a_clear_start_replaces_every_turn_with_the_plan() {
    let mut h = planned();
    send(&mut h, Command::AcceptPlan { clear: true });
    h.session.accept_plan_if_asked().unwrap();
    run(&mut h);
    let compacted: Vec<Compacted> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Compacted(compacted) => Some(compacted),
            _ => None,
        })
        .collect();
    let [compacted] = compacted.try_into().unwrap();
    assert_eq!(compacted.kept_from, 2);
    assert_eq!(compacted.summary, "1. Add x to lib.rs.");
    let request = &h.provider.requests()[1];
    assert_eq!(
        texts(&request.messages),
        [
            "Turns 1 to 1 of this conversation were compacted into this summary:\n\n1. Add x to lib.rs.",
            "The plan is accepted, and the session is back in the mode it was in before planning. Implement it now."
        ]
    );
    assert_eq!(
        h.conversation().messages[..2],
        request.messages[..],
        "a resume folds the same"
    );
}

#[test]
fn switching_the_mode_leaves_planning_and_nothing_is_left_to_accept() {
    let mut h = planned();
    send(&mut h, Command::SetMode(PermissionMode::Allow));
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.session.mode(), PermissionMode::Allow);
    assert_eq!(errors(&h), ["No plan is waiting: /plan starts one."]);
    assert_eq!(h.provider.requests().len(), 1);
}

#[test]
fn planning_again_keeps_the_mode_from_before_the_first() {
    let mut h = planned();
    send(&mut h, Command::Plan("Plan: also y".to_owned()));
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.session.mode(), PermissionMode::Ask);
}

#[test]
fn a_running_session_accepts_the_plan_once_the_planning_turn_ends() {
    let provider = Arc::new(FakeProvider::new(vec![reply("1. Add x.")]));
    let store = Store::new();
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender
        .try_send(Command::Plan("Plan: add x".to_owned()))
        .unwrap();
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind
            && matches!(appended.record.body, RecordBody::TurnFinished(_))
        {
            sender
                .try_send(Command::AcceptPlan { clear: true })
                .unwrap();
            sender.try_send(Command::Quit).unwrap();
        }
    };
    let session = Session::start(
        writer(&store),
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(sink),
    )
    .unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    let after_plan: Vec<&RecordBody> = bodies
        .iter()
        .skip_while(|body| !matches!(body, RecordBody::TurnFinished(_)))
        .filter(|body| {
            matches!(
                body,
                RecordBody::Compacted(_) | RecordBody::Mode(_) | RecordBody::UserInput(_)
            )
        })
        .collect();
    assert!(
        matches!(
            after_plan[..],
            [
                RecordBody::Mode(ModeSet {
                    mode: PermissionMode::Ask
                }),
                RecordBody::Compacted(_),
                RecordBody::UserInput(UserInput { text, .. }),
            ] if text == "The plan is accepted, and the session is back in the mode it was in before planning. Implement it now."
        ),
        "{after_plan:?}"
    );
}

/// A session whose `roles.planner` is `fake/planner` on `planner`, with
/// `other` also able to open as `fake/other`, its own model answering
/// `responses`.
fn with_planner(
    responses: Vec<Vec<Scripted>>,
    planner: &Arc<FakeProvider>,
    other: &Arc<FakeProvider>,
    roles: Roles,
) -> Harness {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(responses));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let waits = Arc::new(Waits::default());
    let mut setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    setup.models = Arc::new(FakeModels {
        models: vec![
            ("planner".to_owned(), Arc::clone(planner)),
            ("other".to_owned(), Arc::clone(other)),
        ],
        ..FakeModels::default()
    });
    setup.roles = roles;
    let session = Session::start(
        writer(&store),
        setup,
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    Harness {
        store,
        provider,
        events,
        waits,
        session,
    }
}

fn planner_role() -> Roles {
    Roles {
        planner: Some("fake/planner".parse().unwrap()),
        ..Roles::default()
    }
}

/// The fake endpoint's `other` model.
fn other_model() -> Binding {
    Binding {
        endpoint: "fake".to_owned(),
        model: "other".to_owned(),
        effort: None,
    }
}

fn turn_models(h: &Harness) -> Vec<String> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.model.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_planner_plans_and_the_session_model_implements_what_is_accepted() {
    let planner = Arc::new(FakeProvider::new(vec![reply("1. Add x.")]));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let mut h = with_planner(vec![reply("Done.")], &planner, &other, planner_role());
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    assert_eq!(planner.requests().len(), 1);
    assert_eq!(h.provider.requests().len(), 0);
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    run(&mut h);
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(turn_models(&h), ["fake/planner", "fake/vendor/model"]);
}

#[test]
fn a_switch_while_a_planner_plans_says_who_takes_over_after_acceptance() {
    let planner = Arc::new(FakeProvider::new(vec![reply("1."), reply("2.")]));
    let other = Arc::new(FakeProvider::new(vec![reply("Done.")]));
    let mut h = with_planner(Vec::new(), &planner, &other, planner_role());
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    send(&mut h, Command::SetModel(other_model()));
    assert!(errors(&h).iter().any(|error| error
        == "Planning continues on fake/planner; fake/other takes over when you accept."));
    send(&mut h, Command::Plan("And y".to_owned()));
    run(&mut h);
    assert_eq!(planner.requests().len(), 2);
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    run(&mut h);
    assert_eq!(other.requests().len(), 1);
}

#[test]
fn without_a_planner_a_switch_moves_the_planning_too_and_says_nothing() {
    let planner = Arc::new(FakeProvider::new(Vec::new()));
    let other = Arc::new(FakeProvider::new(vec![reply("2.")]));
    let mut h = with_planner(vec![reply("1.")], &planner, &other, Roles::default());
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    send(&mut h, Command::SetModel(other_model()));
    send(&mut h, Command::Plan("And y".to_owned()));
    run(&mut h);
    assert_eq!(other.requests().len(), 1);
    assert!(errors(&h).is_empty(), "{:?}", errors(&h));
}

#[test]
fn a_planner_that_cannot_be_used_is_named_and_planning_runs_on_the_session_model() {
    let planner = Arc::new(FakeProvider::new(Vec::new()));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let roles = Roles {
        planner: Some("fake/gone".parse().unwrap()),
        ..Roles::default()
    };
    let mut h = with_planner(vec![reply("1.")], &planner, &other, roles);
    let notice = &errors(&h)[0];
    assert!(
        notice.starts_with("roles.planner names fake/gone, which can't be used"),
        "{notice}"
    );
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    assert_eq!(h.provider.requests().len(), 1);
}

#[test]
fn a_compaction_after_leaving_planning_runs_on_the_session_model() {
    let planner = Arc::new(FakeProvider::new(vec![reply("1. Add x.")]));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let mut h = with_planner(
        vec![reply("One."), reply("Two."), reply("The summary.")],
        &planner,
        &other,
        planner_role(),
    );
    h.say("a");
    h.say("b");
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    send(&mut h, Command::SetMode(PermissionMode::Ask));
    send(&mut h, Command::Compact(String::new()));
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    assert_eq!(planner.requests().len(), 1, "the planner only planned");
    let summary = h.provider.requests().pop().unwrap();
    assert!(
        texts(&summary.messages)
            .last()
            .unwrap()
            .starts_with("Summarize")
    );
}

#[test]
fn an_effort_set_to_the_models_default_reaches_the_next_request_without_one() {
    let planner = Arc::new(FakeProvider::new(Vec::new()));
    let other = Arc::new(FakeProvider::reasoning(vec![reply("One."), reply("Two.")]));
    let mut h = with_planner(Vec::new(), &planner, &other, Roles::default());
    let high = Binding {
        effort: Some(crate::record::Effort::High),
        ..other_model()
    };
    for effort in [Command::SetModel(high), Command::SetEffort(None)] {
        send(&mut h, effort);
        send(
            &mut h,
            Command::Submit(Submission {
                text: "Go.".to_owned(),
                source: InputSource::Tui,
            }),
        );
        run(&mut h);
    }
    let efforts: Vec<_> = other
        .requests()
        .iter()
        .map(|request| request.effort)
        .collect();
    assert_eq!(efforts, [Some(crate::record::Effort::High), None]);
}

#[test]
fn a_switch_after_an_effort_is_set_keeps_that_effort() {
    let planner = Arc::new(FakeProvider::reasoning(vec![reply("Two.")]));
    let other = Arc::new(FakeProvider::reasoning(vec![reply("One.")]));
    let mut h = with_planner(Vec::new(), &planner, &other, Roles::default());
    let go = || {
        Command::Submit(Submission {
            text: "Go.".to_owned(),
            source: InputSource::Tui,
        })
    };
    send(
        &mut h,
        Command::SetModel(Binding {
            effort: Some(crate::record::Effort::High),
            ..other_model()
        }),
    );
    send(&mut h, go());
    run(&mut h);
    send(&mut h, Command::SetEffort(None));
    send(
        &mut h,
        Command::SetModel(Binding {
            model: "planner".to_owned(),
            ..other_model()
        }),
    );
    send(&mut h, go());
    run(&mut h);
    assert_eq!(
        other.requests()[0].effort,
        Some(crate::record::Effort::High)
    );
    assert_eq!(planner.requests()[0].effort, None);
}

#[test]
fn a_switch_that_names_no_effort_keeps_the_sessions() {
    let planner = Arc::new(FakeProvider::new(Vec::new()));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let mut h = with_planner(Vec::new(), &planner, &other, Roles::default());
    h.session.implementer.effort = Some(crate::record::Effort::High);
    send(&mut h, Command::SetModel(other_model()));
    let switched = h
        .bodies()
        .into_iter()
        .find_map(|body| match body {
            RecordBody::Model(set) => Some(set.model),
            _ => None,
        })
        .unwrap();
    assert_eq!(switched.effort, Some(crate::record::Effort::High));
}

#[test]
fn a_planner_set_in_the_session_makes_the_next_plan() {
    let planner = Arc::new(FakeProvider::new(vec![reply("1. Add x.")]));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let mut h = with_planner(vec![reply("Never.")], &planner, &other, Roles::default());
    send(
        &mut h,
        Command::SetRole {
            role: ModelRole::Planner,
            model: planner_role().planner,
        },
    );
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    run(&mut h);
    assert_eq!(turn_models(&h), ["fake/planner"]);
}

#[test]
fn a_plan_is_accepted_once_as_the_last_answer_says() {
    let mut h = planned();
    send(&mut h, Command::AcceptPlan { clear: true });
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    let accepted = h.bodies();
    assert!(
        !accepted
            .iter()
            .any(|body| matches!(body, RecordBody::Compacted(_)))
    );
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.bodies(), accepted);
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(errors(&h), ["No plan is waiting: /plan starts one."]);
}

#[test]
fn a_clear_start_before_any_plan_is_refused_once_and_planning_goes_on() {
    let mut h = harness(Vec::new());
    send(&mut h, Command::Plan("Plan: add x".to_owned()));
    send(&mut h, Command::AcceptPlan { clear: true });
    h.session.accept_plan_if_asked().unwrap();
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(errors(&h), ["There is no plan to start from yet."]);
    assert_eq!(h.session.mode(), PermissionMode::Read);
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.session.mode(), PermissionMode::Ask);
}

/// Accepts the plan, as `h` answers it.
fn accept(h: &mut Harness) {
    send(h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
}

#[test]
fn a_refused_switch_to_auto_leaves_the_plan_waiting_and_a_taken_one_doesnt() {
    let planned_without_sandbox = || {
        let mut h = planned();
        let mut backend = shell::Backend::default();
        backend.auto = Err("no sandbox".to_owned());
        h.session.shell = Some(Arc::new(backend));
        h
    };
    let mut refused = planned_without_sandbox();
    send(&mut refused, Command::SetMode(PermissionMode::Auto));
    assert_eq!(refused.session.mode(), PermissionMode::Read);
    accept(&mut refused);
    assert_eq!(errors(&refused), ["no sandbox"]);
    assert_eq!(refused.session.mode(), PermissionMode::Ask);

    let mut taken = planned_without_sandbox();
    send(&mut taken, Command::AutoWithoutSandbox);
    accept(&mut taken);
    assert_eq!(errors(&taken), ["No plan is waiting: /plan starts one."]);
    assert_eq!(taken.session.mode(), PermissionMode::Auto);
}

#[test]
fn accepting_a_plan_whose_auto_cant_come_back_records_only_why() {
    for clear in [false, true] {
        let mut h = harness(vec![reply("1. Add x.")]);
        h.session.shell = Some(Arc::new(shell::Backend::default()));
        send(&mut h, Command::SetMode(PermissionMode::Auto));
        send(&mut h, Command::Plan("Plan: add x".to_owned()));
        run(&mut h);
        let mut broken = shell::Backend::default();
        broken.auto = Err("no sandbox".to_owned());
        h.session.shell = Some(Arc::new(broken));
        let before = h.bodies().len();
        send(&mut h, Command::AcceptPlan { clear });
        h.session.accept_plan_if_asked().unwrap();
        assert!(matches!(&h.bodies()[before..], [RecordBody::Error(_)]));
        assert_eq!(errors(&h), ["no sandbox"]);
        assert_eq!(h.session.mode(), PermissionMode::Read);
    }
}

#[test]
fn a_plan_made_from_either_auto_turns_the_sandbox_on_and_accepting_it_returns_to_that_auto() {
    for (switch, choice) in [
        (
            Command::SetMode(PermissionMode::Auto),
            PermissionMode::Auto.into(),
        ),
        (Command::AutoWithoutSandbox, ModeChoice::AutoWithoutSandbox),
    ] {
        let mut h = harness(vec![reply("1. Add x.")]);
        let backend = shell::Backend::default();
        let switched = Arc::clone(&backend.switched);
        h.session.shell = Some(Arc::new(backend));
        send(&mut h, switch);
        send(&mut h, Command::Plan("Plan: add x".to_owned()));
        let read = PermissionMode::Read.into();
        assert_eq!(*switched.lock().unwrap(), Some(read));
        run(&mut h);
        accept(&mut h);
        assert_eq!(*switched.lock().unwrap(), Some(choice));
        assert_eq!(h.session.mode(), PermissionMode::Auto);
    }
}

#[test]
fn a_switch_outside_planning_says_nothing_of_the_planner() {
    let planner = Arc::new(FakeProvider::new(Vec::new()));
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let mut h = with_planner(Vec::new(), &planner, &other, planner_role());
    send(&mut h, Command::SetModel(other_model()));
    assert_eq!(errors(&h), Vec::<String>::new());
}
