//! `/compact`: the earlier turns become the model's summary, recorded with
//! the request that wrote it, and later requests start from it.

use super::fake::failing;
use super::*;
use crate::permissions::Exclusions;
use crate::provider::{ContentBlock, ProviderError, RefusedReason, ToolChoice};
use crate::record::{Compacted, Op};
use crate::workspace::Workspace;

fn compacted(h: &Harness) -> Vec<Compacted> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Compacted(compacted) => Some(compacted),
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

fn first_text(message: &Message) -> &str {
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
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
    let refused = ProviderError::Refused {
        reason: RefusedReason::RequestTooLarge,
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
    h.say("d");
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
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
    sender.try_send(Command::Compact).unwrap();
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
    let refused = ProviderError::Refused {
        reason: RefusedReason::ConnectionRefused,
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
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
    block_on(h.session.compact(&CancellationToken::new())).unwrap();
    assert_eq!(compacted(&h), []);
    assert_eq!(errors(&h), ["Nothing was compacted: it was cancelled."]);
    assert_eq!(h.conversation().messages, before);
}

#[test]
fn a_cancel_during_the_wait_for_another_attempt_is_reported_as_a_cancel() {
    let store = Store::new();
    let refused = ProviderError::Refused {
        reason: RefusedReason::ConnectionRefused,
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
    sender.try_send(Command::Compact).unwrap();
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
    sender.try_send(Command::Compact).unwrap();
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

/// A reply whose request reported `input` prompt tokens.
fn reply_holding(text: &str, input: u64) -> Vec<Scripted> {
    let mut script = reply(text);
    script[3] = Scripted::Yield(Ok(crate::provider::StreamEvent::Usage {
        usage: crate::provider::PendingUsage {
            input: Some(input),
            output: Some(20),
            cache_read: None,
            cache_write: None,
        },
        is_final: true,
    }));
    script
}

#[test]
fn a_request_that_left_too_little_room_is_followed_by_a_compaction() {
    // 128,000 tokens: a quarter-window result and a 4,096-token reply need
    // 36,096 free, so 95,000 is too full though under 90%.
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 95_000),
        reply("The summary."),
        reply("Four."),
    ]);
    for input in ["a", "b", "c", "d"] {
        h.say(input);
    }
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(
        record.kept_from, 3,
        "the open turn and the one before are kept"
    );
    let turn_four = &h.provider.requests()[4];
    assert!(first_text(&turn_four.messages[0]).ends_with("The summary."));
}

#[test]
fn a_request_with_room_left_compacts_nothing() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 90_000),
        reply("Four."),
    ]);
    for input in ["a", "b", "c", "d"] {
        h.say(input);
    }
    assert_eq!(compacted(&h), []);
}

#[test]
fn two_compactions_that_leave_the_window_full_stop_the_next_turn() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 120_000),
        reply("First summary."),
        reply_holding("Four.", 120_000),
        reply("Second summary."),
        reply_holding("Five.", 120_000),
    ]);
    for input in ["a", "b", "c", "d", "e"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed);
    }
    let requests = h.provider.requests().len();
    assert_eq!(h.say("f").reason, TurnEnd::Error);
    assert_eq!(
        h.provider.requests().len(),
        requests,
        "nothing more is sent"
    );
    assert_eq!(compacted(&h).len(), 2);
    assert!(
        errors(&h)
            .last()
            .unwrap()
            .starts_with("The context is still full after two compactions"),
        "{:?}",
        errors(&h)
    );
}

#[test]
fn a_request_with_room_left_starts_the_count_again() {
    let mut h = harness(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 120_000),
        reply("First summary."),
        reply_holding("Four.", 50_000),
        reply_holding("Five.", 120_000),
        reply("Second summary."),
        reply_holding("Six.", 120_000),
        reply("Third summary."),
        reply("Seven."),
    ]);
    for input in ["a", "b", "c", "d", "e", "f", "g"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(compacted(&h).len(), 3);
}

/// `script` with its final usage reporting `input` prompt tokens.
fn holding(mut script: Vec<Scripted>, input: u64) -> Vec<Scripted> {
    for step in &mut script {
        if let Scripted::Yield(Ok(crate::provider::StreamEvent::Usage { usage, .. })) = step {
            usage.input = Some(input);
        }
    }
    script
}

/// A harness whose turns offer the file tools, and so `todo`, over a
/// scratch directory.
fn harness_with_tools(responses: Vec<Vec<Scripted>>) -> (Harness, Scratch) {
    let scratch = Scratch::new();
    let mut h = harness(responses);
    h.session.files = Some(Arc::new(FileTools::new(
        Workspace::open(&scratch, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    (h, scratch)
}

const TODO: &str = r#"{"items":[{"text":"look","status":"in_progress"}]}"#;

#[test]
fn a_compaction_between_steps_keeps_the_open_turns_calls_and_results() {
    let (mut h, _scratch) = harness_with_tools(vec![
        reply("One."),
        reply("Two."),
        holding(calls(&[("t1", "todo", TODO)]), 120_000),
        reply("The summary."),
        reply("Done."),
    ]);
    for input in ["a", "b", "c"] {
        h.say(input);
    }
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(record.kept_from, 2);
    // The summary is asked for with the turn's tools, none of which may be
    // called, since earlier calls need them.
    let requests = h.provider.requests();
    let summary = &requests[3];
    assert_ne!(summary.tools, []);
    assert_eq!(summary.tools, requests[2].tools);
    assert_eq!(summary.tool_choice, ToolChoice::None);
    let after = &requests[4];
    let blocks: Vec<&ContentBlock> = after
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .collect();
    assert!(
        blocks
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolUse { id, .. } if id == "t1"))
    );
    assert!(blocks.iter().any(
        |block| matches!(block, ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "t1")
    ));
}

#[test]
fn the_second_refused_compaction_stops_the_turn_before_another_request() {
    // One turn: nothing comes before it, so each compaction is refused.
    let (mut h, _scratch) = harness_with_tools(vec![
        holding(calls(&[("t1", "todo", TODO)]), 120_000),
        holding(calls(&[("t2", "todo", TODO)]), 120_000),
        reply("Never sent."),
    ]);
    assert_eq!(h.say("a").reason, TurnEnd::Error);
    assert_eq!(
        h.provider.requests().len(),
        2,
        "no request after the second refusal"
    );
    assert!(
        errors(&h)
            .last()
            .unwrap()
            .starts_with("The context is still full"),
        "{:?}",
        errors(&h)
    );
}
