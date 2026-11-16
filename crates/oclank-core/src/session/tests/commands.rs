//! The engine task on its command channel, with a front-end that reacts to
//! what the session emits, as a real one does.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Submission};
use crate::record::{InputState, ShutdownReason, UserInput};

mod model;

/// What the front-end sends in answer to an event.
type Reaction = Box<dyn FnMut(&Event) -> Vec<Command> + Send>;

/// What a driven session left behind.
struct Ran {
    fs: SimFs,
    provider: Arc<FakeProvider>,
}

impl Ran {
    fn bodies(&self) -> Vec<RecordBody> {
        lines_of(&self.fs)
            .iter()
            .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
            .collect()
    }

    fn records(&self) -> Vec<Record> {
        lines_of(&self.fs)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn turns(&self) -> Vec<(Vec<Seq>, TurnEnd)> {
        let bodies = self.bodies();
        let started = bodies.iter().filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.inputs.clone()),
            _ => None,
        });
        let finished = bodies.iter().filter_map(|body| match body {
            RecordBody::TurnFinished(finished) => Some(finished.reason),
            _ => None,
        });
        started.zip(finished).collect()
    }

    fn inputs(&self) -> Vec<(Seq, UserInput)> {
        self.records()
            .into_iter()
            .filter_map(|record| match record.body {
                RecordBody::UserInput(input) => Some((record.seq, input)),
                _ => None,
            })
            .collect()
    }

    fn errors(&self) -> Vec<(String, String)> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::Error(error) => Some((error.class, error.message)),
                _ => None,
            })
            .collect()
    }

    fn ends_with_shutdown(&self) -> bool {
        matches!(
            self.bodies().last(),
            Some(RecordBody::Shutdown(shutdown)) if shutdown.reason == ShutdownReason::Quit
        )
    }
}

fn say(text: &str) -> Command {
    Command::Submit(Submission {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Tui,
    })
}

/// Whether `event` is a record of type `kind`.
fn is(event: &Event, kind: &str) -> bool {
    event.is_record()
        && event
            .json_line()
            .unwrap()
            .contains(&format!(r#""type":"{kind}""#))
}

fn is_text(event: &Event) -> bool {
    matches!(event.kind, EventKind::TextDelta { .. })
}

/// Sends `initial`, then runs the session until it ends, sending whatever
/// `react` answers to each event. Without a reaction the front-end keeps no
/// sender, so the channel closes once `initial` is read.
fn drive(responses: Vec<Vec<Scripted>>, initial: Vec<Command>, react: Option<Reaction>) -> Ran {
    let provider = Arc::new(FakeProvider::new(responses));
    let setup = setup(Arc::clone(&provider), &PLAIN);
    drive_on(setup, provider, initial, react)
}

/// As [`drive`], with the session started from `setup` on `provider`.
fn drive_on(
    setup: Setup,
    provider: Arc<FakeProvider>,
    initial: Vec<Command>,
    react: Option<Reaction>,
) -> Ran {
    let fs = SimFs::new();
    let (sender, commands) = mpsc::channel(64);
    for command in initial {
        sender.try_send(command).unwrap();
    }
    let mut react = react.map(|react| (react, sender));
    let sink: EventSink = Box::new(move |event| {
        if let Some((react, sender)) = &mut react {
            for command in react(&event) {
                sender.try_send(command).unwrap();
            }
        }
    });
    let session = Session::start(writer(&fs), setup, sink).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    Ran { fs, provider }
}

/// Quits once `turns` turns have finished.
fn quit_after(turns: usize) -> impl FnMut(&Event) -> Vec<Command> + Send {
    let mut finished = 0;
    move |event| {
        if is(event, "turn_finished") {
            finished += 1;
            if finished == turns {
                return vec![Command::Quit];
            }
        }
        Vec::new()
    }
}

#[test]
fn input_between_turns_starts_a_turn_and_a_quit_ends_the_session() {
    let ran = drive(
        vec![reply("Hello back.")],
        vec![say("Hello.")],
        Some(Box::new(quit_after(1))),
    );
    let [(_, input)] = &ran.inputs()[..] else {
        panic!("expected one input");
    };
    assert_eq!(input.state, InputState::Immediate);
    assert_eq!(ran.turns().len(), 1);
    assert_eq!(ran.turns()[0].1, TurnEnd::Completed);
    assert!(ran.ends_with_shutdown());
}

/// Sends `commands` when the first text of the session streams, then
/// quits after `turns` turns.
fn on_first_text(commands: Vec<Command>, turns: usize) -> Reaction {
    let mut pending = Some(commands);
    let mut quit = quit_after(turns);
    Box::new(move |event| {
        if is_text(event)
            && let Some(commands) = pending.take()
        {
            return commands;
        }
        quit(event)
    })
}

#[test]
fn input_during_a_turn_is_queued_at_once_and_delivered_by_the_next_turn() {
    let ran = drive(
        vec![reply("First."), reply("Second.")],
        vec![say("One.")],
        Some(on_first_text(vec![say("Two."), say("Three.")], 2)),
    );
    let inputs = ran.inputs();
    let states: Vec<InputState> = inputs.iter().map(|(_, input)| input.state).collect();
    assert_eq!(
        states,
        [
            InputState::Immediate,
            InputState::Queued,
            InputState::Queued
        ]
    );
    // Recorded while the first answer streamed, before it was.
    let output = ran
        .records()
        .into_iter()
        .find_map(|record| match record.body {
            RecordBody::ModelOutput(_) => Some(record.seq),
            _ => None,
        });
    assert!(inputs[2].0 < output.unwrap());
    let seqs: Vec<Seq> = inputs.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(
        ran.turns(),
        [
            (vec![seqs[0]], TurnEnd::Completed),
            (vec![seqs[1], seqs[2]], TurnEnd::Completed),
        ]
    );
    assert_eq!(
        ran.provider.requests()[1].messages[2..],
        [
            text(MessageRole::User, "Two."),
            text(MessageRole::User, "Three."),
        ]
    );
    assert!(ran.ends_with_shutdown());
}

#[test]
fn a_cancel_ends_the_turn_and_queued_input_starts_the_next() {
    let ran = drive(
        vec![reply("Never finished."), reply("Second.")],
        vec![say("One.")],
        Some(on_first_text(vec![say("Two."), Command::Cancel], 2)),
    );
    let turns = ran.turns();
    assert_eq!(turns[0].1, TurnEnd::Cancelled);
    assert_eq!(turns[1].1, TurnEnd::Completed);
    assert_eq!(turns[1].0, [ran.inputs()[1].0]);
}

#[test]
fn a_quit_during_a_turn_cancels_it_and_keeps_queued_input_queued() {
    let ran = drive(
        vec![reply("Never finished.")],
        vec![say("One.")],
        Some(on_first_text(vec![say("Two."), Command::Quit], usize::MAX)),
    );
    assert_eq!(ran.turns().len(), 1);
    assert_eq!(ran.turns()[0].1, TurnEnd::Cancelled);
    assert!(ran.ends_with_shutdown());
    let replay = Replay::fold(
        &ran.records(),
        &crate::record::Payloads::new(&ran.fs, &Layout::new(PathBuf::from("/data/sessions/s"))),
    )
    .unwrap();
    assert_eq!(replay.queued_inputs, [ran.inputs()[1].0]);
}

#[test]
fn a_cancel_sent_before_a_step_reserves_nothing() {
    let mut sent = false;
    let ran = drive(
        Vec::new(),
        vec![say("One.")],
        Some(Box::new(move |event: &Event| {
            if is(event, "turn_started") && !sent {
                sent = true;
                return vec![Command::Cancel];
            }
            if is(event, "turn_finished") {
                return vec![Command::Quit];
            }
            Vec::new()
        })),
    );
    assert_eq!(ran.turns()[0].1, TurnEnd::Cancelled);
    assert!(
        !ran.bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::RequestReserved(_)))
    );
    assert_eq!(ran.provider.requests().len(), 0);
}

#[test]
fn a_front_end_that_goes_away_ends_the_session_with_its_input_kept() {
    let ran = drive(Vec::new(), vec![say("One.")], None);
    assert_eq!(ran.turns(), []);
    assert_eq!(ran.inputs().len(), 1);
    assert!(ran.ends_with_shutdown());
}

#[test]
fn a_command_this_build_cannot_act_on_is_answered_with_an_error() {
    let attached = Submission {
        text: "See this.".to_owned(),
        attachments: vec![PathBuf::from("notes.txt")],
        images: Vec::new(),
        source: InputSource::Tui,
    };
    let oversized = say(&"a".repeat(MAX_INLINE_BYTES));
    let ran = drive(
        Vec::new(),
        vec![
            Command::Compact,
            Command::SetMode(PermissionMode::FullAuto),
            Command::Submit(attached),
            oversized,
            Command::Cancel,
            Command::Quit,
        ],
        None,
    );
    let errors = ran.errors();
    let classes: Vec<&str> = errors.iter().map(|(class, _)| class.as_str()).collect();
    assert_eq!(classes, ["unsupported", "mode", "input", "input"]);
    assert_eq!(errors[0].1, "compaction is not available in this build");
    assert_eq!(
        errors[1].1,
        "full-auto runs commands in the sandbox, which is not available here"
    );
    assert_eq!(ran.inputs(), []);
    assert_eq!(ran.turns(), []);
    assert!(ran.ends_with_shutdown());
}

#[test]
fn input_whose_record_cannot_be_written_stops_the_session_with_its_request_open() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("Never recorded.")]));
    let (sender, commands) = mpsc::channel(64);
    sender.try_send(say("One.")).unwrap();
    let faults = fs.clone();
    let mut planned = false;
    let sink: EventSink = Box::new(move |event| {
        if is_text(&event) && !planned {
            planned = true;
            // The queued input's write is the store's next step.
            faults.plan(0, crate::record::sim::Fault::Stop);
            sender.try_send(say("Two.")).unwrap();
        }
    });
    let session = Session::start(writer(&fs), setup(provider, &PLAIN), sink).unwrap();
    let error =
        block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::Write(_)));

    let records: Vec<Record> = lines_of(&fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(matches!(
        records.last().map(|record| &record.body),
        Some(RecordBody::RequestReserved(_))
    ));
    let layout = Layout::new(PathBuf::from("/data/sessions/s"));
    let replay = Replay::fold(&records, &crate::record::Payloads::new(&fs, &layout)).unwrap();
    assert_eq!(replay.open_turn, Some(1));
    assert_eq!(replay.ledger.uncertain, "0.06444".parse().unwrap());
}

#[test]
fn in_exec_the_end_of_input_cancels_nothing_and_delivers_every_queued_input() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("First."), reply("Second.")]));
    let (sender, commands) = mpsc::channel(64);
    sender.try_send(say("One.")).unwrap();
    // The input ends while the first answer streams, right after its last line.
    let mut sender = Some(sender);
    let sink: EventSink = Box::new(move |event| {
        if is_text(&event)
            && let Some(sender) = sender.take()
        {
            sender.try_send(say("Two.")).unwrap();
        }
    });
    let session = Session::start(writer(&fs), setup(Arc::clone(&provider), &PLAIN), sink).unwrap();
    let last = block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(last, RunCompletion::Completed(Some(TurnEnd::Completed)));
    let ran = Ran { fs, provider };
    let states: Vec<InputState> = ran.inputs().iter().map(|(_, input)| input.state).collect();
    assert_eq!(states, [InputState::Immediate, InputState::Queued]);
    let ends: Vec<TurnEnd> = ran.turns().into_iter().map(|(_, end)| end).collect();
    assert_eq!(ends, [TurnEnd::Completed, TurnEnd::Completed]);
    assert!(matches!(
        ran.bodies().last(),
        Some(RecordBody::Shutdown(shutdown)) if shutdown.reason == ShutdownReason::ExecDone
    ));
}

#[test]
fn a_quit_signalled_after_the_input_ended_still_cancels_the_running_turn() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("Never finished.")]));
    let (sender, commands) = mpsc::channel(64);
    sender.try_send(say("One.")).unwrap();
    drop(sender);
    let quit = CancellationToken::new();
    let signal = quit.clone();
    let sink: EventSink = Box::new(move |event| {
        if is_text(&event) {
            signal.cancel();
        }
    });
    let session = Session::start(writer(&fs), setup(Arc::clone(&provider), &PLAIN), sink).unwrap();
    let last = block_on(session.run(commands, Ending::Exec, quit)).unwrap();
    assert_eq!(last, RunCompletion::Completed(Some(TurnEnd::Cancelled)));
    let ran = Ran { fs, provider };
    assert!(ran.ends_with_shutdown());
}

#[test]
fn a_quit_signalled_between_turns_ends_the_session() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let (_sender, commands) = mpsc::channel(64);
    let quit = CancellationToken::new();
    quit.cancel();
    let session = Session::start(
        writer(&fs),
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap();
    assert_eq!(
        block_on(session.run(commands, Ending::Interactive, quit)).unwrap(),
        RunCompletion::Completed(None)
    );
    assert!(Ran { fs, provider }.ends_with_shutdown());
}
