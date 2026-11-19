//! `/plan`: planning runs in read-only mode, and accepting the plan brings
//! back the mode from before and starts the work, from the whole
//! conversation or from the plan alone.

use super::*;
use crate::frontend::Command;
use crate::record::{Compacted, ModeSet, PermissionMode, UserInput};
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
    assert_eq!(h.session.mode(), PermissionMode::ReadOnly);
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
            "The plan is accepted. Implement it now."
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
            "The plan is accepted. Implement it now."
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
    send(&mut h, Command::SetMode(PermissionMode::AutoEdit));
    send(&mut h, Command::AcceptPlan { clear: false });
    h.session.accept_plan_if_asked().unwrap();
    assert_eq!(h.session.mode(), PermissionMode::AutoEdit);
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
                RecordBody::Compacted(_),
                RecordBody::Mode(ModeSet {
                    mode: PermissionMode::Ask
                }),
                RecordBody::UserInput(UserInput { text, .. }),
            ] if text == "The plan is accepted. Implement it now."
        ),
        "{after_plan:?}"
    );
}
