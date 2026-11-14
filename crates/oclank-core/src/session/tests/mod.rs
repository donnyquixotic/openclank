use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::frontend::EventKind;
use crate::provider::{ContentBlock, IdError, Message, MessageRole, Prices};
use crate::record::sim::SimFs;
use crate::record::{
    Binding, Budgets, ConfigSource, Layout, MAX_LINE_BYTES, NewSession, PermissionMode,
    SandboxKind, SandboxState, TurnEnd, TurnFinished,
};
use fake::{FakeModels, FakeProvider, Scripted, Waits, block_on, calls, reply};

mod behavior;
mod bound;
mod commands;
mod edits;
mod fake;
pub(in crate::session) mod grant;
pub(in crate::session) mod ownership;
mod reads;
mod retry;
mod shell;
mod spend;
mod supervisor;
mod tools;

const KNOWN: &str = "canary-9f8e7d6c5b4a";

/// Three dollars a million input tokens and fifteen a million output, so a
/// request reserves 1000 × 3 + 4096 × 15 millionths: $0.06444.
fn prices() -> Prices {
    Prices {
        input: "3".parse().unwrap(),
        output: "15".parse().unwrap(),
        cache_read: None,
        cache_write: None,
    }
}

fn policy() -> Policy {
    Policy {
        mode: PermissionMode::Ask,
        lowered_from: None,
        rules: Vec::new(),
        deny_rules: Vec::new(),
        protected_paths: Vec::new(),
        secret_exclusions: None,
        sandbox: SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
        no_sandbox_flag: false,
        source: ConfigSource::Initial,
        from_answer: None,
        declined: None,
    }
}

fn bindings(endpoint: &str, budget: Option<&str>) -> Bindings {
    let binding = Binding {
        endpoint: endpoint.to_owned(),
        model: "vendor/model".to_owned(),
        effort: None,
    };
    Bindings {
        planner: binding.clone(),
        implementer: binding.clone(),
        reviewer: binding.clone(),
        session_model: binding,
        budgets: Budgets {
            session_usd: budget.map(|amount| amount.parse().unwrap()),
            task_usd: None,
        },
        style: "default".to_owned(),
        source: ConfigSource::Initial,
    }
}

/// A session on a simulated file system, with what it emitted.
struct Harness {
    fs: SimFs,
    provider: Arc<FakeProvider>,
    events: Arc<Mutex<Vec<Event>>>,
    waits: Arc<Waits>,
    session: Session,
}

/// How a harness differs from the plain one.
struct Options {
    budget: Option<&'static str>,
    max_steps: u32,
    registered: &'static [&'static str],
}

const PLAIN: Options = Options {
    budget: None,
    max_steps: 8,
    registered: &[],
};

fn writer(fs: &SimFs) -> Writer {
    writer_knowing(fs, &[])
}

/// As [`writer`], with `known` values besides [`KNOWN`].
fn writer_knowing(fs: &SimFs, known: &[&str]) -> Writer {
    fs.put_dir(std::path::Path::new("/data/sessions"));
    let mut redactor = Redactor::new();
    for value in std::iter::once(&KNOWN).chain(known) {
        redactor.add_known_value(value).unwrap();
    }
    let session = NewSession {
        id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
        repository: "/work/proj".to_owned(),
        worktree: "/work/proj".to_owned(),
        git: None,
        branch: None,
        parent: None,
    };
    let layout = Layout::new(PathBuf::from("/data/sessions/s"));
    Writer::create(Arc::new(fs.clone()), Arc::new(redactor), layout, session).unwrap()
}

fn setup(provider: Arc<FakeProvider>, options: &Options) -> Setup {
    setup_with(provider, options, Arc::default())
}

fn setup_with(provider: Arc<FakeProvider>, options: &Options, waits: Arc<Waits>) -> Setup {
    Setup {
        commands: crate::permissions::CommandRules::default(),
        sources: None,
        max_mode: PermissionMode::FullAuto,
        policy: policy(),
        bindings: bindings("fake", options.budget),
        provider,
        prices: prices(),
        models: Arc::new(FakeModels::default()),
        system: vec![SystemBlock {
            text: "You are a careful engineer.".to_owned(),
            cache_boundary: true,
        }],
        limits: Limits {
            max_output_tokens: 8192,
            idle_timeout: Duration::from_secs(60),
            total_timeout: Duration::from_secs(600),
        },
        max_steps: options.max_steps,
        tools: Registry::new(options.registered.iter().map(|&name| name.to_owned())),
        reads: None,
        writes: None,
        shell: None,
        pause: waits,
    }
}

fn harness_with(responses: Vec<Vec<Scripted>>, options: &Options) -> Harness {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(responses));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let waits = Arc::new(Waits::default());
    let session = Session::start(
        writer(&fs),
        setup_with(Arc::clone(&provider), options, Arc::clone(&waits)),
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    Harness {
        fs,
        provider,
        events,
        waits,
        session,
    }
}

fn harness(responses: Vec<Vec<Scripted>>) -> Harness {
    harness_with(responses, &PLAIN)
}

impl Harness {
    fn say(&mut self, text: &str) -> TurnFinished {
        self.session
            .submit(text.to_owned(), InputSource::Tui)
            .unwrap();
        block_on(self.session.run_turn(&CancellationToken::new())).unwrap()
    }

    /// The lines of the session file, without their newlines.
    fn lines(&self) -> Vec<String> {
        lines_of(&self.fs)
    }

    fn records(&self) -> Vec<Record> {
        self.lines()
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn bodies(&self) -> Vec<RecordBody> {
        self.records()
            .into_iter()
            .map(|record| record.body)
            .collect()
    }

    /// The fold of the file as a reader would see it.
    fn replay(&self) -> Replay {
        Replay::fold(&self.records(), &self.session.writer.payloads()).unwrap()
    }
}

/// The lines of the session file on `fs`, without their newlines.
fn lines_of(fs: &SimFs) -> Vec<String> {
    let segment = Layout::new(PathBuf::from("/data/sessions/s")).segment(1);
    let bytes = fs.snapshot().remove(&segment).unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn text(role: MessageRole, text: &str) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text {
            text: text.to_owned(),
        }],
    }
}

#[test]
fn a_turn_records_its_input_request_output_and_end() {
    let mut h = harness(vec![reply("Hello back.")]);
    let finished = h.say("Hello.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(finished.steps, 1);
    insta::assert_snapshot!(h.lines().join("\n"));
}

#[test]
fn every_record_is_emitted_as_written_with_text_as_it_streams() {
    let mut h = harness(vec![reply("Hello back.")]);
    h.say("Hello.");
    let events = h.events.lock().unwrap();
    let emitted: Vec<&str> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Record(appended) => Some(appended.line.as_str()),
            _ => None,
        })
        .collect();
    // The header is written before the session exists.
    assert_eq!(emitted, h.lines()[1..]);
    let delta = events
        .iter()
        .position(|event| matches!(&event.kind, EventKind::TextDelta { text, .. } if text == "Hello back."))
        .unwrap();
    let output = events
        .iter()
        .position(|event| {
            event
                .json_line()
                .unwrap()
                .contains(r#""type":"model_output""#)
        })
        .unwrap();
    assert!(
        delta < output,
        "text is shown before its output is recorded"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, EventKind::Meter(_)))
    );
    assert!(events.iter().all(|event| event.depth == 0));
}

#[test]
fn each_request_carries_the_replayed_conversation() {
    let mut h = harness(vec![reply("First answer."), reply("Second answer.")]);
    h.say("First question.");
    h.say("Second question.");
    let requests = h.provider.requests();
    assert_eq!(
        requests[1].messages,
        [
            text(MessageRole::User, "First question."),
            text(MessageRole::Assistant, "First answer."),
            text(MessageRole::User, "Second question."),
        ]
    );
    let mut conversation = requests[1].messages.clone();
    conversation.push(text(MessageRole::Assistant, "Second answer."));
    assert_eq!(h.replay().conversation, conversation);
    assert!(requests.iter().all(|request| request.tools.is_empty()));
}

#[test]
fn a_turn_delivers_every_waiting_input_as_its_own_message() {
    let mut h = harness(vec![reply("Both read.")]);
    let first = h
        .session
        .submit("One.".to_owned(), InputSource::Tui)
        .unwrap();
    let second = h
        .session
        .submit("Two.".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
    let started = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::TurnStarted(started) => Some(started),
        _ => None,
    });
    assert_eq!(started.unwrap().inputs, [first, second]);
    assert_eq!(
        h.provider.requests()[0].messages,
        [
            text(MessageRole::User, "One."),
            text(MessageRole::User, "Two.")
        ]
    );
}

#[test]
fn a_turn_needs_waiting_input() {
    let mut h = harness(Vec::new());
    let before = h.lines();
    let error = block_on(h.session.run_turn(&CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::NoInput));
    assert_eq!(h.lines(), before);
}

#[test]
fn input_past_the_inline_bound_as_recorded_is_refused() {
    let mut h = harness(Vec::new());
    let before = h.lines();
    // Two bytes of the bound go to the quotes.
    let fits = "a".repeat(MAX_INLINE_BYTES - 2);
    h.session.submit(fits, InputSource::Stdin).unwrap();
    let after_one = h.lines();
    assert_eq!(after_one.len(), before.len() + 1);
    let over = "a".repeat(MAX_INLINE_BYTES - 1);
    let error = h.session.submit(over, InputSource::Stdin).unwrap_err();
    assert!(
        matches!(error, SessionError::InputTooLarge { bytes } if bytes == MAX_INLINE_BYTES + 1)
    );
    // A control character escapes to six bytes, so short text can pass it.
    let escaped = "\u{1}".repeat(MAX_INLINE_BYTES / 6 + 1);
    let error = h.session.submit(escaped, InputSource::Stdin).unwrap_err();
    assert!(matches!(error, SessionError::InputTooLarge { .. }));
    assert_eq!(h.lines(), after_one);
}

#[test]
fn a_provider_for_another_endpoint_is_refused() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(provider, &PLAIN);
    setup.bindings = bindings("elsewhere", None);
    let Err(error) = Session::start(writer(&fs), setup, Box::new(|_| {})) else {
        panic!("a session started on the wrong endpoint");
    };
    assert!(matches!(error, SessionError::WrongEndpoint { .. }));
}

#[test]
fn the_step_limit_ends_a_model_that_keeps_calling() {
    let options = Options {
        max_steps: 2,
        ..PLAIN
    };
    let mut h = harness_with(
        vec![
            calls(&[("c1", "read", "{}")]),
            calls(&[("c2", "read", "{}")]),
        ],
        &options,
    );
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::MaxSteps);
    assert_eq!(finished.steps, 2);
    assert_eq!(h.provider.requests().len(), 2);
}

#[test]
fn a_turn_that_ended_in_an_error_blocks_the_next() {
    let mut h = harness(Vec::new());
    h.session
        .submit("Go.".to_owned(), InputSource::Tui)
        .unwrap();
    // A turn the session could not finish: started, never ended.
    h.session.start_turn(1, vec![Seq(4)]).unwrap();
    h.session
        .submit("Again.".to_owned(), InputSource::Tui)
        .unwrap();
    let error = block_on(h.session.run_turn(&CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::TurnOpen(1)));
}

#[test]
fn a_backlog_past_the_list_bound_drains_across_turns_oldest_first() {
    let mut h = harness(vec![reply("First batch."), reply("The rest.")]);
    let submitted: Vec<Seq> = (0..15_000)
        .map(|n| {
            h.session
                .submit(format!("{n}"), InputSource::Stdin)
                .unwrap()
        })
        .collect();
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
    let delivered: Vec<Vec<Seq>> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.inputs),
            _ => None,
        })
        .collect();
    let [first, rest] = &delivered[..] else {
        panic!("expected two turns, got {}", delivered.len());
    };
    assert!(rest.len() < first.len(), "the bound cuts the first batch");
    assert!(serde_json::to_vec(first).unwrap().len() <= MAX_LINE_BYTES / 4);
    assert_eq!([&first[..], &rest[..]].concat(), submitted);
    assert_eq!(h.replay().queued_inputs, []);
}

#[test]
fn an_answer_cut_by_the_output_limit_is_recorded_as_truncated_and_ends_the_turn() {
    let mut script = reply("Cut sh");
    script[2] = Scripted::Yield(Ok(crate::provider::StreamEvent::Stop(
        crate::provider::StopReason::MaxTokens,
    )));
    let mut h = harness(vec![script]);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    let output = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let output = output.unwrap();
    assert!(output.truncated_output && !output.partial);
}

#[test]
fn a_session_starts_only_on_a_new_writer() {
    let fs = SimFs::new();
    let mut used = writer(&fs);
    used.append(RecordBody::Title(crate::record::Title {
        text: "earlier".to_owned(),
    }))
    .unwrap();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let Err(error) = Session::start(used, setup(provider, &PLAIN), Box::new(|_| {})) else {
        panic!("a session started on a used writer");
    };
    assert!(matches!(error, SessionError::NotFresh));
}

#[test]
fn a_binding_that_names_no_usable_model_starts_no_session() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(provider, &PLAIN);
    setup.bindings.session_model.endpoint = "Fake".to_owned();
    let Err(error) = Session::start(writer(&fs), setup, Box::new(|_| {})) else {
        panic!("a session started on an invalid binding");
    };
    assert!(
        matches!(error, SessionError::Binding(IdError::Endpoint(ref id)) if id == "Fake"),
        "{error:?}"
    );
    assert_eq!(lines_of(&fs).len(), 1, "only the header");
}

mod reload;
