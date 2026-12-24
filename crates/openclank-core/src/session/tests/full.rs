//! Compaction before a request that wouldn't fit the window: the context
//! the last request held, what the conversation and the prompt gained since
//! and the reply asked for, which is at most a quarter of the window.

use std::fs;

use super::compact::{compacted, errors, first_text};
use super::*;
use crate::permissions::Exclusions;
use crate::provider::{ContentBlock, PendingUsage, StreamEvent, ToolChoice};
use crate::workspace::Workspace;

/// The most output `openclank` asks a request for, before a model lowers it.
const ASKED: u32 = 128_000;

/// A reply whose request reported `input` prompt tokens.
fn reply_holding(text: &str, input: u64) -> Vec<Scripted> {
    holding(reply(text), input)
}

/// `script` with its final usage reporting `input` prompt tokens.
pub(super) fn holding(mut script: Vec<Scripted>, input: u64) -> Vec<Scripted> {
    for step in &mut script {
        if let Scripted::Yield(Ok(StreamEvent::Usage {
            usage: PendingUsage { input: held, .. },
            ..
        })) = step
        {
            *held = Some(input);
        }
    }
    script
}

/// `h` with the file tools, and so `todo`, over a scratch directory.
fn with_file_tools(mut h: Harness) -> (Harness, Scratch) {
    let scratch = Scratch::new();
    h.session.files = Some(file_tools_over(&scratch));
    (h, scratch)
}

/// The file tools over `scratch`.
pub(super) fn file_tools_over(scratch: &Scratch) -> Arc<FileTools> {
    Arc::new(FileTools::new(
        Workspace::open(scratch, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    ))
}

/// A harness whose turns offer the file tools, and so `todo`.
fn harness_with_tools(responses: Vec<Vec<Scripted>>) -> (Harness, Scratch) {
    with_file_tools(harness(responses))
}

/// A harness on `provider` asking for [`ASKED`], as `openclank` does, with
/// the file tools.
fn on_window(provider: FakeProvider) -> (Harness, Scratch) {
    let (mut h, scratch) = with_file_tools(harness_of(provider, &PLAIN));
    h.session.limits.max_output_tokens = ASKED;
    (h, scratch)
}

/// As [`on_window`], on a model with a 1,000,000-token window that takes
/// images and produces [`ASKED`].
fn on_a_million(responses: Vec<Vec<Scripted>>) -> (Harness, Scratch) {
    on_window(FakeProvider::seeing(responses).with_window(1_000_000, ASKED))
}

const TODO: &str = r#"{"items":[{"text":"look","status":"in_progress"}]}"#;

#[test]
fn a_model_whose_cap_nears_its_window_asks_for_a_quarter_and_never_compacts() {
    let replies = ["One.", "Two.", "Three.", "Four."].map(reply).into();
    let (mut h, _scratch) = on_window(FakeProvider::new(replies).with_window(163_840, 147_456));
    for input in ["a", "b", "c", "d"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(compacted(&h), []);
    assert_eq!(errors(&h), Vec::<String>::new());
    let asked: Vec<u32> = h
        .provider
        .requests()
        .iter()
        .map(|request| request.limits.max_output_tokens)
        .collect();
    assert_eq!(asked, [40_960; 4]);
}

#[test]
fn a_million_token_window_still_asks_for_128_000() {
    let (mut h, _scratch) =
        on_window(FakeProvider::new(vec![reply("One.")]).with_window(1_000_000, 200_000));
    h.say("a");
    assert_eq!(h.provider.requests()[0].limits.max_output_tokens, ASKED);
}

/// Whether a fourth turn compacted first, after three on a 1,000,000-token
/// window, the third's request holding `context` tokens; the fourth says
/// `fourth`.
fn fourth_compacts(context: u64, fourth: &str) -> (bool, Harness) {
    let (mut h, scratch) = on_a_million(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", context),
        reply("Four, or a summary."),
        reply("Four, after a summary."),
    ]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(2_000_000, 0);
    fs::write(scratch.join("shot.png"), png).unwrap();
    for input in ["a", "b", "c", fourth] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    (!compacted(&h).is_empty(), h)
}

#[test]
fn a_request_that_would_not_fit_the_window_compacts_first() {
    // With a 128,000-token reply, 850,020 fits and 880,020 doesn't.
    assert!(!fourth_compacts(850_000, "d").0, "850,000 sends");
    let (compacts, h) = fourth_compacts(880_000, "d");
    assert!(compacts, "880,000 compacts first");
    let [record] = compacted(&h).try_into().unwrap();
    assert_eq!(
        record.kept_from, 3,
        "the open turn and the one before are kept"
    );
    let turn_four = &h.provider.requests()[4];
    assert!(first_text(&turn_four.messages[0]).ends_with("Four, or a summary."));
}

/// Three turns on a 1,000,000-token window, the third's request holding
/// 850,000 tokens, then, resumed first when `resume` says, `skills` skills
/// found, each listed in about 360 tokens, and `responses`.
fn skills_found_after(
    skills: usize,
    resume: bool,
    responses: Vec<Vec<Scripted>>,
) -> (Harness, Scratch) {
    let script = [
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 850_000),
    ];
    let (now, after_resume) = if resume {
        (Vec::new(), responses)
    } else {
        (responses, Vec::new())
    };
    let (mut h, scratch) = on_a_million(script.into_iter().chain(now).collect());
    finding_skills(&mut h, &scratch);
    for input in ["a", "b", "c"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    if resume {
        h = resumed(h, &scratch, after_resume);
    }
    let says = "x".repeat(1_000);
    for at in 0..skills {
        let skill = format!("---\nname: s{at}\ndescription: {says}\n---\nDo it.\n");
        scratch.file(&format!("skills/s{at}/SKILL.md"), &skill);
    }
    (h, scratch)
}

/// Has `h` find skills in `scratch`'s `skills` at each turn's start.
fn finding_skills(h: &mut Harness, scratch: &Scratch) {
    h.session.folders = Some(Folders {
        skills: Some(scratch.join("skills")),
        agents: None,
        home: None,
        project: scratch.to_path_buf(),
        reserved: &[],
    });
}

/// `h`'s session resumed as [`on_a_million`] and [`finding_skills`] set it
/// up over `scratch`, answering with `responses`.
fn resumed(h: Harness, scratch: &Scratch, responses: Vec<Vec<Scripted>>) -> Harness {
    let Harness { store, session, .. } = h;
    drop(session);
    let id = store
        .session_dir()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::seeing(responses).with_window(1_000_000, ASKED));
    let setup = setup(Arc::clone(&provider), &PLAIN);
    let session = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    let mut h = Harness {
        store,
        provider,
        events: Arc::default(),
        waits: Arc::default(),
        session,
    };
    h.session.limits.max_output_tokens = ASKED;
    h.session.files = Some(file_tools_over(scratch));
    finding_skills(&mut h, scratch);
    h
}

#[test]
fn skills_found_since_the_last_request_count() {
    let (mut h, _scratch) = skills_found_after(0, true, vec![reply("Four.")]);
    assert_eq!(h.say("d").reason, TurnEnd::Completed);
    assert!(
        compacted(&h).is_empty(),
        "850,000 alone sends after a resume"
    );
    // 120 skills listed take about 43,000 tokens more, also when installed
    // while the session was closed.
    for resume in [false, true] {
        let more = vec![
            reply("Four, or a summary."),
            reply("Four, after a summary."),
        ];
        let (mut h, _scratch) = skills_found_after(120, resume, more);
        assert_eq!(h.say("d").reason, TurnEnd::Completed);
        assert!(
            !compacted(&h).is_empty(),
            "they compact first, resumed: {resume}"
        );
    }
}

#[test]
fn skills_found_still_count_after_a_request_that_failed() {
    // 30 skills listed, about 11,000 tokens, still fit; 15,000 tokens of
    // input after a failed request don't fit beside them.
    for resume in [false, true] {
        let refused = crate::provider::ProviderError::Status {
            code: 400,
            retry_after: None,
            body_excerpt: String::new(),
            usage: crate::provider::UsageSeen::default(),
        };
        let more = vec![
            fake::failing(refused),
            reply("Five, or a summary."),
            reply("Five, after a summary."),
        ];
        let (mut h, _scratch) = skills_found_after(30, resume, more);
        assert_eq!(h.say("d").reason, TurnEnd::Error);
        assert!(
            compacted(&h).is_empty(),
            "the skills alone fit, resumed: {resume}"
        );
        assert_eq!(h.say(&"y".repeat(45_000)).reason, TurnEnd::Completed);
        assert!(
            !compacted(&h).is_empty(),
            "they compact first, resumed: {resume}"
        );
    }
}

#[test]
fn an_image_counts_as_5000_tokens_not_its_bytes() {
    let (compacts, h) = fourth_compacts(700_000, "what is in shot.png?");
    assert!(!compacts, "a 2 MB image sends");
    let turn_four = &h.provider.requests()[3];
    assert!(
        turn_four
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|block| matches!(block, ContentBlock::Image { .. })),
        "the image is attached"
    );
}

/// Whether a third turn compacted before its second request, its first
/// holding 700,000 tokens of a 1,000,000 window and reading `notes.txt`,
/// holding `notes`, six times.
fn compacts_after_reading(notes: &str) -> bool {
    const READ: &str = r#"{"path":"notes.txt"}"#;
    let reads = ["r1", "r2", "r3", "r4", "r5", "r6"].map(|id| (id, "read", READ));
    let (mut h, scratch) = on_a_million(vec![
        reply("One."),
        reply("Two."),
        holding(calls(&reads), 700_000),
        reply("Done, or a summary."),
        reply("Done, after a summary."),
    ]);
    scratch.file("notes.txt", notes);
    for input in ["a", "b", "c"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    !compacted(&h).is_empty()
}

#[test]
fn what_the_conversation_gained_since_the_last_request_counts() {
    assert!(!compacts_after_reading("short\n"), "700,000 alone sends");
    // Each read shows about 100,000 bytes: 600,000 in all, about 200,000
    // tokens.
    let notes = format!("{}\n", "x".repeat(99)).repeat(1_000);
    assert!(
        compacts_after_reading(&notes),
        "600,000 bytes of results compact first"
    );
}

#[test]
fn two_compactions_that_leave_the_request_too_large_stop_the_next_turn() {
    let (mut h, _scratch) = on_a_million(vec![
        reply("One."),
        reply("Two."),
        reply_holding("Three.", 900_000),
        reply("First summary."),
        reply_holding("Four.", 900_000),
        reply("Second summary."),
        reply_holding("Five.", 900_000),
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
        reply_holding("Three.", 125_000),
        reply("First summary."),
        reply_holding("Four.", 50_000),
        reply_holding("Five.", 125_000),
        reply("Second summary."),
        reply_holding("Six.", 125_000),
        reply("Third summary."),
        reply("Seven."),
    ]);
    for input in ["a", "b", "c", "d", "e", "f", "g"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(compacted(&h).len(), 3);
}

#[test]
fn a_compaction_between_steps_keeps_the_open_turns_calls_and_results() {
    let (mut h, _scratch) = harness_with_tools(vec![
        reply("One."),
        reply("Two."),
        holding(calls(&[("t1", "todo", TODO)]), 125_000),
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

/// A reply that finishes three `write` calls with 200,000 bytes of content
/// each, under the 256 KiB a call's arguments may hold, then ends with
/// `end`.
fn large_writes_then(end: Scripted) -> Vec<Scripted> {
    let args = serde_json::json!({ "path": "big.txt", "content": "x".repeat(200_000) });
    let args = args.to_string();
    let mut script = calls(&[
        ("w1", "write", &args),
        ("w2", "write", &args),
        ("w3", "write", &args),
    ]);
    // Started, then each call's start, arguments and end.
    script.truncate(1 + 3 * 3);
    script.push(end);
    script
}

/// Whether a fourth turn compacted first, after three on a
/// 1,000,000-token window, the last request holding 700,000 tokens, and
/// a third turn's reply that `stopped` after its finished call.
fn compacts_after_a_stopped_call(stopped: Vec<Scripted>) -> bool {
    let (mut h, _scratch) = on_a_million(vec![
        reply("One."),
        reply_holding("Two.", 700_000),
        stopped,
        reply("Four, or a summary."),
        reply("Four, after a summary."),
    ]);
    for input in ["a", "b", "c", "d"] {
        h.say(input);
    }
    !compacted(&h).is_empty()
}

#[test]
fn the_finished_calls_of_a_stopped_reply_count_as_gained() {
    let refused = crate::provider::ProviderError::Unsupported {
        capability: "images".to_owned(),
    };
    assert!(
        compacts_after_a_stopped_call(large_writes_then(Scripted::Cancel)),
        "a cancelled reply's 600,000 bytes of writes compact first"
    );
    assert!(
        compacts_after_a_stopped_call(large_writes_then(Scripted::Yield(Err(refused)))),
        "a failed reply's 600,000 bytes of writes compact first"
    );
}
