//! `/compact`: the earlier turns become the model's summary, recorded with
//! the request that wrote it, and later requests start from it.

use super::fake::failing;
use super::*;
use crate::provider::{ContentBlock, ProviderError, ToolChoice};
use crate::record::{Compacted, Op};
use crate::session::compact::SUMMARY_PROMPT;
use crate::session::inbox::Inbound;

pub(super) fn compacted(h: &Harness) -> Vec<Compacted> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Compacted(compacted) => Some(compacted),
            _ => None,
        })
        .collect()
}

pub(super) fn errors(h: &Harness) -> Vec<String> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) => Some(error.message),
            _ => None,
        })
        .collect()
}

pub(super) fn first_text(message: &Message) -> &str {
    match &message.content[0] {
        ContentBlock::Text { text } => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_turns_before_the_last_two_become_the_summary() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
        reply("Four."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(record.kept_from, 2);
    assert_eq!(record.summary, "The summary.");
    let requests = h.provider.requests();
    let summary_request = &requests[3];
    assert_eq!(summary_request.tool_choice, ToolChoice::None);
    assert_eq!(summary_request.messages.len(), 3, "turn 1 and the prompt");
    assert!(first_text(summary_request.messages.last().unwrap()).starts_with("Summarize"));
    let streamed =
        h.events.lock().unwrap().iter().any(
            |event| matches!(&event.kind, EventKind::TextDelta { op, .. } if *op == record.op),
        );
    assert!(!streamed, "the summary is not shown as a reply");
    h.say("d");
    let next = &h.provider.requests()[4];
    assert!(
        first_text(&next.messages[0])
            .starts_with("Turns 1 to 1 of this conversation were compacted")
            && first_text(&next.messages[0]).ends_with("The summary."),
        "{:?}",
        next.messages[0]
    );
    assert_eq!(
        first_text(&next.messages[1]),
        "b",
        "turn 2 is kept as it was"
    );
    assert_eq!(
        next.messages.len(),
        6,
        "the summary, turns 2 and 3, and the new input"
    );
    assert_eq!(
        h.conversation().messages[..6],
        next.messages[..],
        "a resume folds the same"
    );
}

#[test]
fn a_session_too_short_to_compact_says_so_and_sends_nothing() {
    let mut h = harness(vec![reply("One."), reply("Two.")]);
    h.say("a");
    h.say("b");
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h), []);
    assert!(
        errors(&h)[0].starts_with("Nothing to compact yet"),
        "{:?}",
        errors(&h)
    );
    assert_eq!(h.provider.requests().len(), 2);
}

#[test]
fn a_failed_summary_compacts_nothing_and_says_why() {
    let refused = ProviderError::Unsupported {
        capability: "images".to_owned(),
    };
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        failing(refused),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h), []);
    assert!(
        errors(&h)[0].starts_with("Nothing was compacted: "),
        "{:?}",
        errors(&h)
    );
    assert_eq!(
        h.conversation().messages.len(),
        6,
        "the turns stay as they were"
    );
}

#[test]
fn a_second_compaction_summarizes_the_first_summary_and_what_followed() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("First summary."),
        reply("Four."),
        reply("Second summary."),
        reply("Five."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    h.say("d");
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    let records = compacted(&h);
    assert_eq!(
        records
            .iter()
            .map(|record| record.kept_from)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    let second = &h.provider.requests()[5];
    let texts: Vec<&str> = second.messages.iter().map(first_text).collect();
    assert!(texts[0].ends_with("First summary."), "{texts:?}");
    assert_eq!(texts[1..3], ["b", "Two."], "turn 2, summarized now");
    assert!(texts[3].starts_with("Summarize"), "{texts:?}");
    h.say("e");
    let next = &h.provider.requests()[6];
    let texts: Vec<&str> = next.messages.iter().map(first_text).collect();
    assert!(
        texts[0].starts_with("Turns 1 to 2 of this conversation")
            && texts[0].ends_with("Second summary.")
    );
    assert_eq!(texts[1..], ["c", "Three.", "d", "Four.", "e"]);
}

#[test]
fn the_compact_command_compacts_once_no_turn_runs() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    let (sender, commands) = tokio::sync::mpsc::channel(4);
    sender.try_send(Command::Compact(String::new())).unwrap();
    drop(sender);
    let Harness { session, store, .. } = h;
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let summaries: Vec<String> = files::bodies_of(&store)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Compacted(compacted) => Some(compacted.summary),
            _ => None,
        })
        .collect();
    assert_eq!(summaries, ["The summary."]);
}

#[test]
fn a_retryable_failure_is_retried_under_the_same_operation() {
    let refused = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        failing(refused),
        reply("The summary."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    let [record] = compacted(&h).try_into().unwrap();
    let attempts: Vec<(Op, u32)> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::RequestStarted(started) if started.op == record.op => {
                Some((started.op, started.attempt))
            }
            _ => None,
        })
        .collect();
    assert_eq!(attempts, [(record.op, 1), (record.op, 2)]);
}

#[test]
fn a_cancelled_summary_leaves_the_turns_as_they_were() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        vec![Scripted::Cancel],
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    let before = h.conversation().messages;
    block_on(h.session.compact("", &CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h), []);
    assert_eq!(errors(&h), ["Nothing was compacted: it was cancelled."]);
    assert_eq!(h.conversation().messages, before);
}

#[test]
fn a_cancel_during_the_wait_for_another_attempt_is_reported_as_a_cancel() {
    let store = Store::new();
    let refused = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    let provider = Arc::new(FakeProvider::new(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        failing(refused),
    ]));
    let waits = Arc::new(Waits {
        forever: true,
        ..Waits::default()
    });
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender.try_send(Command::Compact(String::new())).unwrap();
    let outcomes = Mutex::new(0);
    let sink: EventSink = Box::new(move |event| {
        let line = event.json_line().unwrap();
        if line.contains(r#""type":"request_outcome""#) {
            let mut seen = outcomes.lock().unwrap();
            *seen += 1;
            // The summary's failed attempt: a cancel comes during the wait.
            if *seen == 4 {
                sender.try_send(Command::Cancel).unwrap();
            }
        } else if line.contains(r#""class":"compact""#) {
            sender.try_send(Command::Quit).unwrap();
        }
    });
    let setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    let mut session = Session::start(writer(&store), setup, sink).unwrap();
    for input in ["a", "b", "c"] {
        session.submit(input.to_owned(), InputSource::Tui).unwrap();
        block_on(session.run_turn(&CancellationToken::new())).unwrap();
    }
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let errors: Vec<String> = files::bodies_of(&store)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) => Some(error.message),
            _ => None,
        })
        .collect();
    assert_eq!(errors, ["Nothing was compacted: it was cancelled."]);
    assert_eq!(provider.requests().len(), 4, "no attempt after the cancel");
}

/// Runs three turns, then `/compact`, submitting `typed` while the summary
/// request streams, until a record `done` names is written. Returns the
/// records, the commands that ran and the provider.
fn typed_during_a_summary(
    typed: &'static [&'static str],
    done: fn(&RecordBody) -> bool,
) -> (Vec<RecordBody>, Vec<String>, Arc<FakeProvider>) {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
        reply("Four."),
    ]));
    let backend = shell::Backend::default();
    let ran = Arc::clone(&backend.ran);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(backend));
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender.try_send(Command::Compact(String::new())).unwrap();
    let requests = Mutex::new(0);
    let sink: EventSink = Box::new(move |event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        if matches!(appended.record.body, RecordBody::RequestStarted(_)) {
            let mut started = requests.lock().unwrap();
            *started += 1;
            if *started == 4 {
                for text in typed {
                    sender
                        .try_send(Command::Submit(crate::frontend::Submission {
                            text: (*text).to_owned(),
                            source: InputSource::Tui,
                        }))
                        .unwrap();
                }
            }
        } else if done(&appended.record.body) {
            sender.try_send(Command::Quit).unwrap();
        }
    });
    let mut session = Session::start(writer(&store), setup, sink).unwrap();
    for input in ["a", "b", "c"] {
        session.submit(input.to_owned(), InputSource::Tui).unwrap();
        block_on(session.run_turn(&CancellationToken::new())).unwrap();
    }
    // A command that never runs would leave the session waiting for
    // input; the deadline turns that into a failure instead of a hang.
    let quit = CancellationToken::new();
    let deadline = quit.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        deadline.cancel();
    });
    block_on(session.run(commands, Ending::Interactive, quit)).unwrap();
    let ran = ran.lock().unwrap().clone();
    (files::bodies_of(&store), ran, provider)
}

#[test]
fn a_command_typed_during_a_summary_runs_once_it_is_done() {
    let (bodies, ran, _) = typed_during_a_summary(&["!git status"], |body| {
        matches!(body, RecordBody::CommandRan(_))
    });
    assert_eq!(ran, ["git status"]);
    assert!(
        bodies
            .iter()
            .any(|body| matches!(body, RecordBody::Compacted(_)))
    );
}

#[test]
fn a_command_and_a_message_typed_during_a_summary_reach_the_next_turn_as_a_result() {
    let (_, ran, provider) = typed_during_a_summary(
        &["!git status", "explain the result"],
        |body| matches!(body, RecordBody::TurnFinished(finished) if finished.turn == 4),
    );
    assert_eq!(ran, ["git status"]);
    let next = &provider.requests()[4];
    let texts: Vec<&str> = next
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("The user typed `!git status` to run it themselves.")),
        "{texts:?}"
    );
    assert!(
        !texts.contains(&"!git status"),
        "not delivered as literal text"
    );
}

/// The last message of the summary request `/compact` sends with `text`
/// after three turns.
fn compact_prompt(text: &str) -> String {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    let compact = Command::Compact(text.to_owned());
    h.session.handle(Inbound::Command(compact), None).unwrap();
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h).len(), 1);
    let summary = h.provider.requests().pop().unwrap();
    first_text(summary.messages.last().unwrap()).to_owned()
}

#[test]
fn compact_with_text_asks_the_summary_to_keep_it_and_alone_asks_as_before() {
    assert_eq!(
        compact_prompt("keep the API unchanged"),
        format!(
            "{SUMMARY_PROMPT}\n\nThe user's instructions on what to keep: keep the API unchanged"
        )
    );
    assert_eq!(compact_prompt(""), SUMMARY_PROMPT);
}

#[test]
fn a_compaction_asked_twice_runs_once_with_the_last_text() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
        reply("Never."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    for text in ["keep the first", "keep the second"] {
        let compact = Command::Compact(text.to_owned());
        h.session.handle(Inbound::Command(compact), None).unwrap();
    }
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    let asked = h.provider.requests().pop().unwrap();
    assert!(first_text(asked.messages.last().unwrap()).ends_with("keep the second"));
    let compacted = h.bodies();
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    assert_eq!(h.bodies(), compacted);
}

#[test]
fn compact_again_with_no_turn_since_says_so_and_sends_nothing_whatever_its_focus() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("First summary."),
        reply("Four."),
        reply("Second summary."),
    ]);
    let compact = |h: &mut Harness, focus: &str| {
        let compact = Command::Compact(focus.to_owned());
        h.session.handle(Inbound::Command(compact), None).unwrap();
        block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    };
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    compact(&mut h, "");
    let held = h.conversation().messages;
    compact(&mut h, "");
    compact(&mut h, "the names");
    assert_eq!(h.provider.requests().len(), 4, "one summary was asked for");
    assert_eq!(
        errors(&h),
        ["Nothing to compact yet: the last turns are kept as they are."; 2]
    );
    assert_eq!(h.conversation().messages, held);
    h.say("d");
    compact(&mut h, "");
    let summaries: Vec<String> = compacted(&h).into_iter().map(|one| one.summary).collect();
    assert_eq!(summaries, ["First summary.", "Second summary."]);
}

#[test]
fn compact_summarizes_a_first_turn_that_is_one_unanswered_message() {
    let refused = ProviderError::Unsupported {
        capability: "images".to_owned(),
    };
    let mut h = harness(vec![
        failing(refused),
        reply("Two."),
        reply("Three."),
        reply("The summary."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    let compact = Command::Compact(String::new());
    h.session.handle(Inbound::Command(compact), None).unwrap();
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h).len(), 1);
}
