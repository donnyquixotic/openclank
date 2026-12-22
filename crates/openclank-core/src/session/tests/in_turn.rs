//! Compaction inside a turn: when the last turns take more than half the
//! window, everything before the model's last reply becomes a summary, and
//! the message that started the turn, that reply and its results stay as
//! they were.

use std::{fs, iter};

use tokio::sync::mpsc;

use super::compact::{compacted, errors, first_text};
use super::full::holding;
use super::*;
use crate::frontend::{Command, Submission};
use crate::provider::{ContentBlock, ToolChoice};
use crate::record::{CompactedInTurn, Goal, GoalStop};
use crate::session::compact::{STILL_FULL, SUMMARY_PROMPT, TOO_LARGE_ALONE};
use crate::session::inbox::Inbound;
use crate::tools::FileTools;

/// The model's window in tokens. A read of `big.txt` is cut to a quarter
/// of it, so two reads take half, and the reply asks for 4,096.
const WINDOW: u32 = 30_000;

const BIG: &str = r#"{"path":"big.txt"}"#;

/// A reply reading `big.txt` once for each of `ids`, whose request held
/// `input` tokens.
fn reads(ids: &[&str], input: u64) -> Vec<Scripted> {
    let uses: Vec<(&str, &str, &str)> = ids.iter().map(|&id| (id, "read", BIG)).collect();
    holding(calls(&uses), input)
}

/// A turn's steps whose second leaves no room for a third: two reads, then
/// two more, with provider state, from a request holding 25,000 tokens;
/// then the summary request answers `summary`, and the third step `last`.
fn filling(summary: Vec<Scripted>, last: Vec<Scripted>) -> Vec<Vec<Scripted>> {
    vec![
        reads(&["r1", "r2"], 5_000),
        fake::with_state(reads(&["r3", "r4"], 25_000)),
        summary,
        last,
    ]
}

/// A session in allow mode over `root`, on `provider`.
fn setup_on(provider: &Arc<FakeProvider>, root: &Scratch) -> Setup {
    let mut setup = setup(Arc::clone(provider), &PLAIN);
    setup.mode = PermissionMode::Allow;
    setup.files = Some(Arc::new(FileTools::new(
        crate::workspace::Workspace::open(root, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup
}

/// A provider on a [`WINDOW`]-token model answering with `responses`.
fn on_window(responses: Vec<Vec<Scripted>>) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(responses).with_window(WINDOW, fake::MAX_OUTPUT))
}

/// A harness for `session`, on `provider` and `store`.
fn harnessed(store: Store, provider: Arc<FakeProvider>, session: Session) -> Harness {
    Harness {
        store,
        provider,
        events: Arc::default(),
        waits: Arc::default(),
        session,
    }
}

/// A session over a scratch project holding `big.txt`, 30,000 bytes, and
/// `kept.txt`, its model answering with `responses` on a [`WINDOW`].
fn project(responses: Vec<Vec<Scripted>>) -> (Harness, Scratch) {
    project_prompted(responses, None)
}

/// As [`project`], with `system` as the system prompt when given.
fn project_prompted(responses: Vec<Vec<Scripted>>, system: Option<String>) -> (Harness, Scratch) {
    let root = Scratch::new();
    root.file("big.txt", &format!("{}\n", "x".repeat(99)).repeat(300));
    root.file("kept.txt", "one\n");
    let store = Store::new();
    let provider = on_window(responses);
    let mut setup = setup_on(&provider, &root);
    if let Some(text) = system {
        setup.system = vec![SystemBlock {
            text,
            cache_boundary: true,
        }];
    }
    let session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
    (harnessed(store, provider, session), root)
}

/// The session in `store` over `root`, resumed on a model answering with
/// `responses`.
fn resumed(store: Store, root: &Scratch, responses: Vec<Vec<Scripted>>) -> Harness {
    let id = store
        .session_dir()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = on_window(responses);
    let session = Session::resume(opened, setup_on(&provider, root), Box::new(|_| {})).unwrap();
    harnessed(store, provider, session)
}

fn cuts(bodies: Vec<RecordBody>) -> Vec<CompactedInTurn> {
    bodies
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::CompactedInTurn(cut) => Some(cut),
            _ => None,
        })
        .collect()
}

/// The ids of the calls and of the results in `messages`.
fn call_ids(messages: &[Message]) -> (Vec<&str>, Vec<&str>) {
    let blocks = messages.iter().flat_map(|message| &message.content);
    let called = blocks
        .clone()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let answered = blocks
        .filter_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    (called, answered)
}

#[test]
fn a_turn_whose_steps_fill_the_window_is_cut_before_its_last_reply_and_finishes() {
    let (mut h, _root) = project(filling(reply("The summary."), reply("Done.")));
    assert_eq!(h.say("read it all").reason, TurnEnd::Completed);
    let [cut] = cuts(h.bodies()).try_into().unwrap();
    assert_eq!(compacted(&h), [], "not the turns before the last two");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(cut.summary, "The summary.");
    assert_eq!(cut.kept_reply, requests[1].tags.op);
    assert_eq!(cut.op, requests[2].tags.op);
    let after = &requests[3].messages;
    assert!(
        first_text(&after[0]).starts_with("The conversation before your latest reply")
            && first_text(&after[0]).ends_with("The summary."),
        "{:?}",
        after[0]
    );
    assert_eq!(after[1], requests[0].messages[0], "the opening, as it was");
    assert_eq!(
        call_ids(after),
        (vec!["r3", "r4"], vec!["r3", "r4"]),
        "the last reply's calls and results, and none summarized"
    );
    let ContentBlock::Opaque { endpoint, .. } = &after[2].content[0] else {
        panic!("the kept reply's state: {:?}", after[2]);
    };
    assert_eq!(endpoint.as_deref(), Some("fake"));
    assert_eq!(after.len(), 5);
}

#[test]
fn the_summary_request_is_the_last_request_and_the_prompt_with_no_tool_callable() {
    let (mut h, _root) = project(filling(reply("The summary."), reply("Done.")));
    h.say("read it all");
    let requests = h.provider.requests();
    let (last, summary) = (&requests[1], &requests[2]);
    let (prompt, asked) = summary.messages.split_last().unwrap();
    assert_eq!(asked, last.messages);
    assert!(first_text(prompt).starts_with("Summarize the conversation"));
    assert_eq!(summary.tool_choice, ToolChoice::None);
    assert_ne!(summary.tools, []);
    assert_eq!(summary.tools, last.tools);
}

#[test]
fn a_resumed_session_sends_the_request_the_live_one_does() {
    let next = |resume: bool| {
        let mut replies = filling(reply("The summary."), reply("Done."));
        replies.push(reply("Next."));
        let (mut h, root) = project(replies);
        h.say("read it all");
        if resume {
            let Harness { store, session, .. } = h;
            drop(session);
            h = resumed(store, &root, vec![reply("Next.")]);
        }
        h.say("and then");
        h.provider.requests().pop().unwrap().messages
    };
    let live = next(false);
    assert!(first_text(&live[0]).ends_with("The summary."), "{live:?}");
    assert_eq!(next(true), live);
}

#[test]
fn a_resumed_session_with_one_turn_near_the_window_sends_the_next_without_a_note() {
    let (mut h, root) = project(vec![holding(reply("One."), 25_000)]);
    h.say("a");
    let Harness { store, session, .. } = h;
    drop(session);
    let mut h = resumed(store, &root, vec![reply("Two.")]);
    assert_eq!(h.say("b").reason, TurnEnd::Completed);
    assert_eq!(errors(&h), [] as [String; 0]);
    assert_eq!(compacted(&h), []);
}

#[test]
fn a_first_turn_over_the_window_with_nothing_to_summarize_stops_on_the_second_try() {
    let read_kept = |id| holding(calls(&[(id, "read", r#"{"path":"kept.txt"}"#)]), 27_000);
    let (mut h, _root) = project(vec![read_kept("k1"), read_kept("k2"), reply("Never sent.")]);
    assert_eq!(h.say("read it").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(errors(&h), [STILL_FULL]);
    assert_eq!(compacted(&h), []);
}

#[test]
fn undo_after_a_cut_restores_a_file_a_summarized_step_changed() {
    let read_kept = ("k", "read", r#"{"path":"kept.txt"}"#);
    let edit = r#"{"path":"kept.txt","old_string":"one","new_string":"two"}"#;
    let (mut h, root) = project(vec![
        holding(calls(&[read_kept]), 5_000),
        holding(calls(&[("e", "edit", edit)]), 5_000),
        reads(&["r1", "r2"], 10_000),
        reads(&["r3", "r4"], 25_000),
        reply("The summary."),
        reply("Done."),
    ]);
    assert_eq!(h.say("change kept.txt").reason, TurnEnd::Completed);
    let [cut] = cuts(h.bodies()).try_into().unwrap();
    assert_eq!(cut.kept_reply, h.provider.requests()[3].tags.op);
    let kept = root.join("kept.txt");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "two\n");
    h.session
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert_eq!(fs::read_to_string(&kept).unwrap(), "one\n");
}

#[test]
fn three_oversized_steps_in_a_row_stop_after_two_summaries() {
    let (mut h, _root) = project(vec![
        reads(&["r1", "r2"], 5_000),
        reads(&["r3", "r4"], 25_000),
        reply("First summary."),
        reads(&["r5", "r6"], 25_000),
        reply("Second summary."),
        reads(&["r7", "r8"], 25_000),
        reply("Never sent."),
    ]);
    assert_eq!(h.say("read it all").reason, TurnEnd::Error);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 6, "nothing after the third");
    assert_eq!(cuts(h.bodies()).len(), 2);
    assert_eq!(errors(&h), [STILL_FULL]);
    let after_two = &requests[5].messages;
    assert!(first_text(&after_two[0]).ends_with("Second summary."));
    assert_eq!(
        first_text(&after_two[1]),
        "read it all",
        "the opening, again"
    );
    assert_eq!(call_ids(after_two), (vec!["r5", "r6"], vec!["r5", "r6"]));
}

#[test]
fn a_reply_with_nothing_before_it_but_the_request_stops_with_no_summary() {
    let (mut h, _root) = project(vec![
        reads(&["r1", "r2"], 25_000),
        reply("A summary, never asked for."),
        reply("Never sent."),
    ]);
    assert_eq!(h.say("read it all").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(cuts(h.bodies()), []);
    assert_eq!(errors(&h), [TOO_LARGE_ALONE]);
}

#[test]
fn a_last_step_too_large_for_the_window_alone_stops_with_no_summary() {
    let (mut h, _root) = project(vec![
        reads(&["r1"], 5_000),
        reads(&["r2", "r3", "r4", "r5"], 25_000),
        reply("A summary, never asked for."),
        reply("Never sent."),
    ]);
    assert_eq!(h.say("read it all").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(cuts(h.bodies()), []);
    assert_eq!(errors(&h), [TOO_LARGE_ALONE]);
}

#[test]
fn a_last_step_that_fits_alone_but_not_beside_the_system_prompt_stops_with_no_summary() {
    // 36,000 bytes are about 12,000 tokens: with the opening, the last reply
    // and its two reads, and the reply's room, more than the window.
    let (mut h, _root) = project_prompted(
        filling(reply("A summary, never asked for."), reply("Never sent.")),
        Some("x".repeat(36_000)),
    );
    assert_eq!(h.say("read it all").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(cuts(h.bodies()), []);
    assert_eq!(errors(&h), [TOO_LARGE_ALONE]);
}

#[test]
fn last_turns_within_half_the_window_compact_as_before() {
    let (mut h, _root) = project(vec![
        reply("One."),
        reply("Two."),
        reads(&["r1"], 25_000),
        reply("The summary."),
        reply("Done."),
    ]);
    for input in ["a", "b", "read it"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(cuts(h.bodies()), []);
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(record.kept_from, 2, "turns 2 and 3 are kept");
}

#[test]
fn a_long_turn_after_short_ones_is_cut_inside_it() {
    let mut replies = vec![reply("One."), reply("Two.")];
    replies.extend(filling(reply("The summary."), reply("Done.")));
    let (mut h, _root) = project(replies);
    for input in ["a", "b", "read it all"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(compacted(&h), []);
    assert_eq!(cuts(h.bodies()).len(), 1);
    let requests = h.provider.requests();
    assert_eq!(
        first_text(&requests[4].messages[0]),
        "a",
        "turn 1 is summarized"
    );
    let after = &requests[5].messages;
    assert_eq!(first_text(&after[1]), "read it all");
    assert_eq!(
        after.len(),
        5,
        "the summary, the opening, the reply, two results"
    );
}

#[test]
fn a_cancelled_summary_leaves_the_turn_as_it_was() {
    let (mut h, _root) = project(filling(vec![Scripted::Cancel], reply("Never sent.")));
    assert_eq!(h.say("read it all").reason, TurnEnd::Cancelled);
    assert_eq!(cuts(h.bodies()), []);
    assert_eq!(errors(&h), ["Nothing was compacted: it was cancelled."]);
    let records = h.records();
    let summary_op = h.provider.requests()[2].tags.op;
    let asked = records
        .iter()
        .position(|record| {
            matches!(&record.body, RecordBody::RequestStarted(started) if started.op == summary_op)
        })
        .unwrap();
    assert_eq!(
        h.conversation().messages,
        Conversation::of(&records[..asked]).unwrap().messages
    );
}

/// Runs a session on [`filling`]'s steps then `after`, as `exec` runs one,
/// sent `command`; returns how the last turn ended and the records.
fn run_filling(command: Command, after: Vec<Vec<Scripted>>) -> (Option<TurnEnd>, Vec<RecordBody>) {
    let mut replies = filling(reply("The summary."), reply("Done."));
    replies.extend(after);
    let (last, records, _) = run(command, replies);
    (
        last,
        records.into_iter().map(|record| record.body).collect(),
    )
}

/// Runs a session on `replies`, as `exec` runs one, sent `command`; returns
/// how the last turn ended, the records and the provider.
fn run(
    command: Command,
    replies: Vec<Vec<Scripted>>,
) -> (Option<TurnEnd>, Vec<Record>, Arc<FakeProvider>) {
    let (h, _root) = project(replies);
    let (sender, commands) = mpsc::channel(1);
    sender.try_send(command).unwrap();
    drop(sender);
    let Harness {
        session,
        store,
        provider,
        ..
    } = h;
    let last = block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    (last, records_of(&store), provider)
}

fn submission(text: &str) -> Submission {
    Submission {
        text: text.to_owned(),
        source: InputSource::ExecArg,
    }
}

#[test]
fn an_exec_run_that_fills_the_window_completes() {
    let (last, bodies) = run_filling(Command::Submit(submission("read it all")), Vec::new());
    assert_eq!(last, Some(TurnEnd::Completed));
    assert_eq!(cuts(bodies).len(), 1);
}

#[test]
fn a_goal_turn_that_fills_the_window_completes_and_is_judged() {
    let (_, bodies) = run_filling(
        Command::SetGoal(submission("read it all")),
        vec![reply("met: all of it was read")],
    );
    let ends: Vec<TurnEnd> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnFinished(finished) => Some(finished.reason),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [TurnEnd::Completed]);
    assert!(
        bodies
            .iter()
            .any(|body| matches!(body, RecordBody::Goal(Goal::Stopped { why: GoalStop::Met })))
    );
    assert_eq!(cuts(bodies).len(), 1);
}

#[test]
fn a_cut_before_the_judge_keeps_the_finished_turns_opening() {
    let (_, records, provider) = run(
        Command::SetGoal(submission("read it all")),
        vec![
            reads(&["r1", "r2"], 5_000),
            reads(&["r3", "r4"], 5_000),
            holding(reply("Done."), 27_000),
            reply("The summary."),
            reply("met: all of it was read"),
        ],
    );
    let bodies = records.iter().map(|record| record.body.clone()).collect();
    let [cut] = cuts(bodies).try_into().unwrap();
    let requests = provider.requests();
    assert_eq!(cut.kept_reply, requests[2].tags.op, "the final reply");
    let opening = &requests[0].messages[0];
    let judged = &requests[4].messages;
    assert_eq!(&judged[1], opening, "the opening, as it was");
    assert_eq!(
        judged.len(),
        4,
        "the summary, the opening, the reply, the question"
    );
    let replayed = Conversation::of(&records).unwrap().messages;
    assert_eq!(&replayed[1], opening, "a replay keeps it too");
}

#[test]
fn a_finished_turn_with_only_its_opening_before_the_last_reply_pauses_the_goal_with_no_summary() {
    let (_, records, provider) = run(
        Command::SetGoal(submission("read it all")),
        vec![
            // 60,000 bytes: the turn takes more than half the window.
            holding(reply(&"z".repeat(60_000)), 27_000),
            reply("A summary, never asked for."),
            reply("met: never asked"),
        ],
    );
    let bodies: Vec<RecordBody> = records.into_iter().map(|record| record.body).collect();
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(cuts(bodies.clone()), []);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Goal(Goal::Stopped { why: GoalStop::Unusable { message } }) if message == TOO_LARGE_ALONE
    )));
}

#[test]
fn the_next_goal_turn_counts_what_a_cut_before_the_judge_kept() {
    // The first turn's final reply, 36,000 bytes or about 12,000 tokens,
    // is kept by the cut before the first judgement, and puts the last two
    // turns past half the window.
    let (_, records, _) = run(
        Command::SetGoal(submission("read it all")),
        vec![
            reads(&["r1", "r2"], 5_000),
            reads(&["r3", "r4"], 5_000),
            holding(reply(&"d".repeat(36_000)), 27_000),
            reply("First summary."),
            reply("not met: read more"),
            reads(&["r5"], 27_000),
            reply("Second summary."),
            reply("Done again."),
            reply("met: all of it was read"),
        ],
    );
    let bodies: Vec<RecordBody> = records.into_iter().map(|record| record.body).collect();
    assert_eq!(cuts(bodies.clone()).len(), 2);
    assert!(
        !bodies.iter().any(|body| matches!(
            body,
            RecordBody::Error(error) if error.message.starts_with("Nothing to compact yet")
        )),
        "the second turn is cut too, not refused"
    );
}

#[test]
fn a_message_after_a_step_too_large_alone_compacts_what_came_before_it_and_is_answered() {
    let (mut h, _root) = project(vec![
        reads(&["r1", "r2", "r3", "r4", "r5"], 5_000),
        reply("The summary."),
        reply("Five files."),
    ]);
    assert_eq!(h.say("read them all").reason, TurnEnd::Error);
    assert_eq!(errors(&h), [TOO_LARGE_ALONE]);
    assert_eq!(
        h.say("Which files did you read?").reason,
        TurnEnd::Completed
    );
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(record.kept_from, 2, "everything before the new message");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 3);
    let summary = &requests[1];
    let held = bound::tokens(&summary.messages, WINDOW)
        + bound::prefix_tokens(&summary.system, &summary.tools)
        + u64::from(summary.limits.max_output_tokens);
    assert!(
        held <= u64::from(WINDOW),
        "the summary request fits: {held}"
    );
    let after = &requests[2].messages;
    assert!(first_text(&after[0]).ends_with("The summary."));
    assert_eq!(first_text(&after[1]), "Which files did you read?");
    assert_eq!(after.len(), 2, "the summary and the message, as they were");
}

#[test]
fn a_goal_turn_whose_step_is_too_large_alone_pauses_the_goal_saying_so() {
    let (_, records, _) = run(
        Command::SetGoal(submission("read them all")),
        vec![reads(&["r1", "r2", "r3", "r4", "r5"], 5_000)],
    );
    assert!(records.iter().any(|record| matches!(
        &record.body,
        RecordBody::Goal(Goal::Stopped { why: GoalStop::Unusable { message } }) if message == TOO_LARGE_ALONE
    )));
}

#[test]
fn an_automatic_summary_after_a_compact_with_text_sends_the_prompt_alone() {
    let first = || {
        vec![
            reply("One."),
            reply("Two."),
            reply("Three."),
            reply("Kept."),
        ]
    };
    let mut before_the_last_turns = first();
    before_the_last_turns.extend([
        reads(&["r1"], 25_000),
        reply("The summary."),
        reply("Done."),
    ]);
    let mut inside_a_turn = first();
    inside_a_turn.extend(filling(reply("The summary."), reply("Done.")));
    for (replies, cut) in [(before_the_last_turns, false), (inside_a_turn, true)] {
        let (mut h, _root) = project(replies);
        for input in ["a", "b", "c"] {
            h.say(input);
        }
        let compact = Command::Compact("keep the API unchanged".to_owned());
        h.session.handle(Inbound::Command(compact), None).unwrap();
        block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
        assert_eq!(h.say("read it all").reason, TurnEnd::Completed);
        assert_eq!(cuts(h.bodies()).len(), usize::from(cut));
        assert_eq!(compacted(&h).len(), 2 - usize::from(cut));
        let prompts: Vec<String> = h
            .provider
            .requests()
            .iter()
            .filter_map(|request| match &request.messages.last()?.content[0] {
                ContentBlock::Text { text } if text.starts_with("Summarize") => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prompts,
            [
                format!(
                    "{SUMMARY_PROMPT}\n\nThe user's instructions on what to keep: keep the API unchanged"
                ),
                SUMMARY_PROMPT.to_owned(),
            ],
            "cut: {cut}"
        );
    }
}

#[test]
fn compact_with_only_a_cuts_summary_before_the_last_two_turns_sends_nothing() {
    let filling = filling(reply("The summary."), reply("Done."));
    let responses = iter::once(reply("Hello."))
        .chain(filling)
        .chain([reply("More."), reply("Never.")]);
    let (mut h, _root) = project(responses.collect());
    for input in ["hello", "read it all", "go on"] {
        h.say(input);
    }
    assert_eq!(cuts(h.bodies()).len(), 1);
    let compact = Command::Compact(String::new());
    h.session.handle(Inbound::Command(compact), None).unwrap();
    block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    assert_eq!(h.provider.requests().len(), 6);
    assert!(errors(&h)[0].starts_with("Nothing to compact yet"));
}
