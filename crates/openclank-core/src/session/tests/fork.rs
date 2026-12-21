//! `/fork`: a copy of the conversation up to a point, opened as a resume of
//! it, which starts fresh on cost and is told of the fork with its first
//! turn; the original keeps all it had.

use super::compact::first_text;
use super::fake::with_state;
use super::*;
use crate::permissions::Exclusions;
use crate::record::{Forked, SessionId, read};
use crate::scratch::Scratch;
use crate::session::background::Lasting;
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// The session `id` in `store` resumed on a model answering `responses`,
/// with the provider and what it emitted.
fn opened(
    store: &Store,
    id: SessionId,
    responses: Vec<Vec<Scripted>>,
) -> (Session, Arc<FakeProvider>, Arc<Mutex<Vec<Event>>>) {
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(responses));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let session = Session::resume(
        opened,
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    (session, provider, events)
}

/// The fork `events` say was written.
fn forked(events: &Mutex<Vec<Event>>) -> SessionId {
    events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event.kind {
            EventKind::Forked { fork, .. } => Some(fork),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_fork_from_an_earlier_message_is_its_copy_up_to_there_and_starts_fresh() {
    let mut h = harness(vec![reply("First answer."), reply("Second answer.")]);
    h.say("First question.");
    h.say("Second question.");
    let original = h.records();
    let second = original
        .iter()
        .find(|record| matches!(&record.body, RecordBody::UserInput(input) if input.text == "Second question."))
        .unwrap()
        .seq;
    h.session.fork(Some(second)).unwrap();
    assert!(h.session.quitting, "the original ends for the fork");
    let id = h.session.writer.session();
    assert_eq!(
        read(&h.store.0, id).unwrap(),
        original,
        "the original is as it was"
    );
    let fork = forked(&h.events);
    let copied = read(&h.store.0, fork).unwrap();
    assert_eq!(
        copied.len(),
        original.iter().filter(|record| record.seq < second).count()
    );
    let RecordBody::Header(header) = &copied[0].body else {
        panic!("no header");
    };
    assert_eq!(
        header.forked,
        Some(Forked {
            from: original[0].session,
            at: Seq(second.0 - 1)
        })
    );
    for (copy, record) in copied.iter().zip(&original).skip(1) {
        assert_eq!(
            (copy.seq, &copy.at, &copy.body),
            (record.seq, &record.at, &record.body)
        );
    }
    let (mut session, provider, events) = opened(&h.store, fork, vec![reply("Fresh answer.")]);
    let meter = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::Meter(spent) => Some(*spent),
            _ => None,
        });
    assert_eq!(meter, Some(Spending::default()), "its cost starts at $0");
    session
        .submit("Another question.".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let request = &provider.requests()[0];
    assert_eq!(
        request.messages[..2],
        [
            text(MessageRole::User, "First question."),
            text(MessageRole::Assistant, "First answer."),
        ]
    );
    let last = &request.messages[2];
    assert!(
        matches!(&last.content[0], ContentBlock::Text { text } if text.starts_with("This conversation was forked"))
    );
    assert_eq!(
        last.content[1],
        ContentBlock::Text {
            text: "Another question.".to_owned()
        }
    );
}

#[test]
fn a_fork_of_a_fork_opens_after_its_original_is_deleted() {
    let mut h = harness(vec![reply("Answer.")]);
    h.say("Question.");
    h.session.fork(None).unwrap();
    let fork = forked(&h.events);
    std::fs::remove_dir_all(h.store.0.join(h.session.writer.session().to_string())).unwrap();
    let (mut session, _, events) = opened(&h.store, fork, vec![reply("Again.")]);
    session
        .submit("More.".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    session.fork(None).unwrap();
    let second = forked(&events);
    let copied = read(&h.store.0, second).unwrap();
    let RecordBody::Header(header) = &copied[0].body else {
        panic!("no header");
    };
    assert_eq!(header.forked.map(|forked| forked.from), Some(fork));
    let (_, _, reopened) = opened(&h.store, second, Vec::new());
    let meter = reopened
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::Meter(spent) => Some(*spent),
            _ => None,
        });
    assert_eq!(meter, Some(Spending::default()));
}

#[cfg(unix)]
#[test]
fn a_fork_that_cant_be_written_says_why_and_the_session_goes_on() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = harness(vec![reply("Answer.")]);
    h.say("Question.");
    let sessions = h.store.0.to_path_buf();
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o500)).unwrap();
    let forked = h.session.fork(None);
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o700)).unwrap();
    forked.unwrap();
    assert!(!h.session.quitting);
    assert!(h.bodies().iter().any(|body| matches!(body,
        RecordBody::Error(error) if error.class == "fork" && error.message.starts_with("The fork couldn't be written"))));
}

#[test]
fn a_forks_first_request_is_what_a_resume_there_would_send_with_the_note() {
    for (point, summarized) in [("c", false), ("d", true)] {
        let mut h = harness(vec![
            with_state(calls(&[("r", "read", r#"{"path":"a.txt"}"#)])),
            with_state(reply("One.")),
            reply("Two."),
            reply("Three."),
            reply("The summary."),
            reply("Four."),
        ]);
        for input in ["a", "b", "c"] {
            h.say(input);
        }
        block_on(h.session.compact("", &CancellationToken::new())).unwrap();
        h.say("d");
        let records = h.records();
        let at = records
            .iter()
            .find(|record| matches!(&record.body, RecordBody::UserInput(input) if input.text == point))
            .unwrap()
            .seq;
        let before: Vec<Record> = records
            .into_iter()
            .filter(|record| record.seq < at)
            .collect();
        let resumed = Conversation::of(&before).unwrap().messages;
        h.session.fork(Some(at)).unwrap();
        let (mut session, provider, _) = opened(&h.store, forked(&h.events), vec![reply("Again.")]);
        session.submit("e".to_owned(), InputSource::Tui).unwrap();
        block_on(session.run_turn(&CancellationToken::new())).unwrap();
        let request = &provider.requests()[0];
        assert_eq!(
            request.messages[..resumed.len()],
            resumed[..],
            "from before {point}"
        );
        let note = &request.messages[resumed.len()];
        assert!(
            matches!(&note.content[0], ContentBlock::Text { text } if text.starts_with("This conversation was forked"))
        );
        assert_eq!(
            first_text(&request.messages[0]).starts_with("Turns 1 to"),
            summarized
        );
        let called = request.messages.iter().any(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolUse { .. }))
        });
        assert_eq!(called, !summarized, "the tool call, unless summarized");
    }
}

#[test]
fn a_read_an_agent_was_allowed_for_the_session_goes_with_the_fork() {
    let mut h = harness(vec![reply("Answer.")]);
    h.say("Question.");
    // As an agent's yes for the session leaves it, for this session's next
    // step to take.
    let directory = PathBuf::from("/elsewhere/docs");
    h.session
        .lasting
        .lock()
        .unwrap()
        .push(Lasting::Read(directory.clone()));
    h.session.fork(None).unwrap();
    let reads = h
        .events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::Forked { reads, .. } => Some(reads.clone()),
            _ => None,
        });
    assert_eq!(reads, Some(vec![directory]));
}

#[test]
fn read_output_of_a_call_before_the_fork_says_to_run_it_again() {
    let mut h = harness(vec![reply("One."), reply("Two.")]);
    h.say("a");
    h.say("b");
    let at = h
        .records()
        .iter()
        .find(|record| matches!(&record.body, RecordBody::UserInput(input) if input.text == "b"))
        .unwrap()
        .seq;
    h.session.fork(Some(at)).unwrap();
    let fork = forked(&h.events);
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("o", "read_output", r#"{"id":2}"#)]),
        reply("Done."),
    ]));
    // read_output is offered with the shell, which needs the file tools.
    let root = Scratch::new();
    let mut setup = setup(provider, &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    setup.shell = Some(Arc::new(shell::Backend::default()));
    let opened = crate::record::open(&h.store.0, fork, Arc::new(Redactor::new())).unwrap();
    let mut session = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    session.submit("c".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let answer = read(&h.store.0, fork)
        .unwrap()
        .into_iter()
        .find_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome.result),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        answer,
        "Call 2 ran before this session was forked, and its saved output stays with the original session: run or call it again if you need its output."
    );
}
