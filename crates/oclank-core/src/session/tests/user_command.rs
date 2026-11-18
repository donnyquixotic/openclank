//! `!command` in a session: it runs without asking and starts no turn, and
//! the next message delivers its result to the model.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::record::{CommandRan, Exit};

/// Submits `inputs` from the terminal, runs the session until `quit_on` is
/// recorded, and returns the records, the commands that ran and the
/// provider.
fn session_with(
    inputs: &[&str],
    quit_on: fn(&RecordBody) -> bool,
) -> (Vec<RecordBody>, Vec<String>, Arc<FakeProvider>) {
    session_from(inputs, InputSource::Tui, quit_on)
}

fn session_from(
    inputs: &[&str],
    source: InputSource,
    quit_on: fn(&RecordBody) -> bool,
) -> (Vec<RecordBody>, Vec<String>, Arc<FakeProvider>) {
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let store = Store::new();
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(backend));
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            assert!(
                !matches!(appended.record.body, RecordBody::ApprovalRequested(_)),
                "a !command asked"
            );
            if quit_on(&appended.record.body) {
                sender.try_send(Command::Quit).unwrap();
            }
        }
    };
    let mut session =
        Session::start(writer_knowing(&store, &["sk-typed"]), setup, Box::new(sink)).unwrap();
    for input in inputs {
        session.submit((*input).to_owned(), source).unwrap();
    }
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let ran = ran.lock().unwrap().clone();
    (files::bodies_of(&store), ran, provider)
}

#[test]
fn a_command_runs_without_asking_and_the_next_message_delivers_its_result() {
    let (bodies, ran, provider) = session_with(&["!git status", "explain"], |body| {
        matches!(body, RecordBody::TurnFinished(_))
    });
    assert_eq!(ran, ["git status"]);
    let ran_record = bodies.iter().find_map(|body| match body {
        RecordBody::CommandRan(CommandRan { exit, text, .. }) => Some((*exit, text.as_str())),
        _ => None,
    });
    assert_eq!(
        ran_record,
        Some((Some(Exit::Code(0)), "Exit code 0. No output."))
    );
    let request = &provider.requests()[0];
    let texts: Vec<&ContentBlock> = request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .collect();
    assert_eq!(
        texts,
        [
            &ContentBlock::Text {
                text: "The user typed `!git status` to run it themselves. Exit code 0. No output."
                    .to_owned()
            },
            &ContentBlock::Text {
                text: "explain".to_owned()
            },
        ]
    );
}

#[test]
fn a_command_alone_starts_no_turn() {
    let (bodies, ran, provider) =
        session_with(&["!ls"], |body| matches!(body, RecordBody::CommandRan(_)));
    assert_eq!(ran, ["ls"]);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::TurnStarted(_)))
    );
    assert_eq!(provider.requests().len(), 0);
}

#[test]
fn a_denied_command_runs_as_typed_and_its_record_is_redacted() {
    let (bodies, ran, _) = session_with(&["!git push --force origin sk-typed"], |body| {
        matches!(body, RecordBody::CommandRan(_))
    });
    assert_eq!(ran, ["git push --force origin sk-typed"]);
    let recorded = bodies.iter().find_map(|body| match body {
        RecordBody::UserInput(input) => Some(input.text.clone()),
        _ => None,
    });
    assert!(!recorded.unwrap().contains("sk-typed"));
    let started = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::CommandStarted(_)));
    let ended = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::CommandRan(_)));
    assert!(started < ended && started.is_some());
}

#[test]
fn text_from_exec_is_never_a_command() {
    let (bodies, ran, provider) = session_from(&["!ls"], InputSource::ExecArg, |body| {
        matches!(
            body,
            RecordBody::TurnFinished(_) | RecordBody::CommandRan(_)
        )
    });
    assert_eq!(ran, Vec::<String>::new());
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::CommandRan(_)))
    );
    assert_eq!(
        provider.requests()[0].messages[0].content,
        [ContentBlock::Text {
            text: "!ls".to_owned()
        }]
    );
}

#[test]
fn a_command_runs_exactly_as_typed() {
    let typed = "printf '<%s>\\n' report\\ ";
    let (_, ran, _) = session_with(&[&format!("!{typed}")], |body| {
        matches!(body, RecordBody::CommandRan(_))
    });
    assert_eq!(ran, [typed]);
}

#[test]
fn a_command_typed_during_a_turn_runs_when_the_turn_ends() {
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let store = Store::new();
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(backend));
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            let command = match appended.record.body {
                RecordBody::TurnStarted(_) => Command::Submit(crate::frontend::Submission {
                    text: "!pwd".to_owned(),
                    source: InputSource::Tui,
                }),
                RecordBody::CommandRan(_) => Command::Quit,
                _ => return,
            };
            sender.try_send(command).unwrap();
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    assert_eq!(*ran.lock().unwrap(), ["pwd"]);
    let bodies = files::bodies_of(&store);
    let order: Vec<&str> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnFinished(_) => Some("turn finished"),
            RecordBody::CommandStarted(_) => Some("command started"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["turn finished", "command started"]);
    assert_eq!(provider.requests().len(), 1);
}
