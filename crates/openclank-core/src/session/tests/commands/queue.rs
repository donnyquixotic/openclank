//! Input sent while a turn runs (D93): the turn's next step delivers it, a
//! `!command` holds it for the turn's end, and Up takes it back until then.

use std::sync::Arc;

use super::*;
use crate::record::InputReturned;
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// The inputs each `input_delivered` record delivered.
fn delivered(ran: &Ran) -> Vec<Vec<Seq>> {
    ran.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::InputDelivered(delivered) => Some(delivered.inputs),
            _ => None,
        })
        .collect()
}

/// Sends `commands` when the first request starts, while its step runs,
/// then quits after `turns` turns.
fn on_first_request(commands: Vec<Command>, turns: usize) -> Reaction {
    let mut pending = Some(commands);
    let mut quit = quit_after(turns);
    Box::new(move |event| {
        if is(event, "request_started")
            && let Some(commands) = pending.take()
        {
            return commands;
        }
        quit(event)
    })
}

#[test]
fn input_sent_while_a_call_runs_reaches_the_model_at_the_next_step_of_the_same_turn() {
    let ran = drive(
        vec![calls(&[("c1", "read", "{}")]), reply("Done.")],
        vec![say("One.")],
        Some(on_first_request(vec![say("Two."), say("Three.")], 1)),
    );
    let seqs: Vec<Seq> = ran.inputs().iter().map(|(seq, _)| *seq).collect();
    assert_eq!(ran.turns(), [(vec![seqs[0]], TurnEnd::Completed)]);
    assert_eq!(delivered(&ran), [vec![seqs[1], seqs[2]]]);
    let requests = ran.provider.requests();
    let (first, second) = (&requests[0].messages, &requests[1].messages);
    // What the first step sent is unchanged, then the call's result, then
    // the messages in the order they were typed.
    assert_eq!(second[..first.len()], first[..]);
    assert!(matches!(
        second[first.len() + 1].content[0],
        ContentBlock::ToolResult { .. }
    ));
    assert_eq!(
        second[first.len() + 2..],
        [
            text(MessageRole::User, "Two."),
            text(MessageRole::User, "Three."),
        ]
    );
}

#[test]
fn a_command_waits_for_the_turns_end_and_holds_the_message_behind_it() {
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("c1", "read", "{}")]),
        reply("Done."),
        reply("Next."),
    ]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(shell::Backend::default()));
    let ran = drive_on(
        setup,
        provider,
        vec![say("One.")],
        Some(on_first_request(vec![say("!git status"), say("Two.")], 2)),
    );
    let seqs: Vec<Seq> = ran.inputs().iter().map(|(seq, _)| *seq).collect();
    assert_eq!(delivered(&ran), Vec::<Vec<Seq>>::new());
    assert_eq!(
        ran.turns(),
        [
            (vec![seqs[0]], TurnEnd::Completed),
            (vec![seqs[1], seqs[2]], TurnEnd::Completed),
        ]
    );
}

#[test]
fn up_takes_the_queued_input_back_and_no_step_delivers_it() {
    let ran = drive(
        vec![calls(&[("c1", "read", "{}")]), reply("Done.")],
        vec![say("One.")],
        Some(on_first_request(
            vec![say("!git status"), say("Two."), Command::TakeBack],
            1,
        )),
    );
    let seqs: Vec<Seq> = ran.inputs().iter().map(|(seq, _)| *seq).collect();
    let returned: Vec<InputReturned> = ran
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::InputReturned(returned) => Some(returned),
            _ => None,
        })
        .collect();
    // Messages first, so Enter doesn't run the message as a command.
    assert_eq!(
        returned,
        [InputReturned {
            inputs: vec![seqs[2], seqs[1]],
            text: "Two.\n!git status".to_owned(),
        }]
    );
    assert_eq!(delivered(&ran), Vec::<Vec<Seq>>::new());
    assert_eq!(ran.turns().len(), 1);
    assert_eq!(
        Conversation::of(&ran.records()).unwrap().queued,
        Vec::<Seq>::new()
    );
}

#[test]
fn a_file_attached_during_a_turn_is_replayed_as_it_was_after_the_file_changes() {
    let root = Scratch::new();
    root.file("work/notes.md", "plan\n");
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("c1", "read", "{}")]),
        reply("Done."),
    ]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root.join("work"), &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let ran = drive_on(
        setup,
        Arc::clone(&provider),
        vec![say("One.")],
        Some(on_first_request(vec![say("and @notes.md")], 1)),
    );
    let seen = provider.requests()[1].messages.clone();
    assert!(seen.last().unwrap().content.iter().any(|block| matches!(
        block,
        ContentBlock::Text { text } if text.contains("plan")
    )));
    root.file("work/notes.md", "changed\n");
    let rebuilt = Conversation::of(&ran.records()).unwrap().messages;
    assert_eq!(rebuilt[..seen.len()], seen[..]);
}
