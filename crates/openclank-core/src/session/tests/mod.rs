use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::frontend::EventKind;
use crate::provider::{ContentBlock, IdError, Message, MessageRole, Prices};
use crate::record::{TurnEnd, TurnFinished};
use crate::scratch::Scratch;
use fake::{FakeModels, FakeProvider, Scripted, Waits, block_on, calls, empty_reply, reply};

mod attach;
mod background;
mod background_commands;
mod behavior;
mod broken_rules;
mod commands;
mod compact;
mod delegate;
mod diff;
mod fake;
mod fallback;
mod files;
mod fork;
mod found;
mod full;
mod goal;
mod hooks;
mod in_turn;
mod limit;
mod mcp;
mod plan;
mod resume;
mod retry;
mod shell;
mod skills;
mod spend;
mod tools;
mod undo;
mod user_command;
mod web_fetch;
mod writers;

const KNOWN: &str = "canary-9f8e7d6c5b4a";

/// Three dollars a million input tokens and fifteen a million output, so a
/// reply costs 1000 × 3 + 20 × 15 millionths: $0.0033.
fn prices() -> Prices {
    Prices {
        input: "3".parse().unwrap(),
        output: "15".parse().unwrap(),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    }
}

fn binding(endpoint: &str) -> Binding {
    Binding {
        endpoint: endpoint.to_owned(),
        model: "vendor/model".to_owned(),
        effort: None,
    }
}

/// The sessions directory of one test, which holds one session.
#[derive(Clone)]
struct Store(Arc<Scratch>);

impl Store {
    fn new() -> Self {
        Self(Arc::new(Scratch::new()))
    }

    /// The one session's directory.
    fn session_dir(&self) -> PathBuf {
        let mut entries = std::fs::read_dir(&**self.0).unwrap();
        let dir = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none(), "one session per store");
        dir
    }
}

/// The lines of the session file in `store`, without their newlines.
fn lines_of(store: &Store) -> Vec<String> {
    std::fs::read_to_string(store.session_dir().join("session.jsonl"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The records of the session file in `store`.
fn records_of(store: &Store) -> Vec<Record> {
    lines_of(store)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `lines` with the fields that differ between runs replaced, for a
/// snapshot.
fn stable(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            value["at"] = "<at>".into();
            value["session"] = "<session>".into();
            if value.get("openclank").is_some() {
                value["openclank"] = "<version>".into();
            }
            value.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A session on a scratch data directory, with what it emitted.
struct Harness {
    store: Store,
    provider: Arc<FakeProvider>,
    events: Arc<Mutex<Vec<Event>>>,
    waits: Arc<Waits>,
    session: Session,
}

/// How a harness differs from the plain one.
struct Options {
    /// The session model has no price.
    unpriced: bool,
}

const PLAIN: Options = Options { unpriced: false };

fn writer(store: &Store) -> Writer {
    writer_knowing(store, &[])
}

/// As [`writer`], with `known` values besides [`KNOWN`].
fn writer_knowing(store: &Store, known: &[&str]) -> Writer {
    let mut redactor = Redactor::new();
    for value in std::iter::once(&KNOWN).chain(known) {
        redactor.add_key(value).unwrap();
    }
    Writer::create(&store.0, Arc::new(redactor)).unwrap()
}

fn setup(provider: Arc<FakeProvider>, options: &Options) -> Setup {
    setup_with(provider, options, Arc::default())
}

fn setup_with(provider: Arc<FakeProvider>, options: &Options, waits: Arc<Waits>) -> Setup {
    Setup {
        workspace: "/work/proj".to_owned(),
        mode: PermissionMode::Ask,
        rules: Rules::default(),
        rule_files: None,
        model: binding("fake"),
        provider,
        prices: (!options.unpriced).then(prices),
        models: Arc::new(FakeModels::default()),
        system: vec![SystemBlock {
            text: "You are a careful engineer.".to_owned(),
            cache_boundary: true,
        }],
        limits: Limits {
            max_output_tokens: 8192,
            idle_timeout: Duration::from_secs(60),
        },
        files: None,
        shell: None,
        fetcher: None,
        mcp: None,
        skills: Skills::default(),
        agents: Agents::default(),
        folders: None,
        left_out: Vec::new(),
        roles: Roles::default(),
        max_agents: DEFAULT_MAX_AGENTS,
        hooks: Arc::default(),
        hook_runner: None,
        pause: waits,
    }
}

fn harness_with(responses: Vec<Vec<Scripted>>, options: &Options) -> Harness {
    harness_of(FakeProvider::new(responses), options)
}

/// A harness on `provider`.
fn harness_of(provider: FakeProvider, options: &Options) -> Harness {
    let store = Store::new();
    let provider = Arc::new(provider);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let waits = Arc::new(Waits::default());
    let session = Session::start(
        writer(&store),
        setup_with(Arc::clone(&provider), options, Arc::clone(&waits)),
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    Harness {
        store,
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
        lines_of(&self.store)
    }

    fn records(&self) -> Vec<Record> {
        records_of(&self.store)
    }

    fn bodies(&self) -> Vec<RecordBody> {
        self.records()
            .into_iter()
            .map(|record| record.body)
            .collect()
    }

    /// The fold of the file as a reader would see it.
    fn conversation(&self) -> Conversation {
        Conversation::of(&self.records()).unwrap()
    }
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
    insta::assert_snapshot!(stable(&h.lines()));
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
    assert_eq!(emitted, h.lines());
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
    let id = h.session.writer.session();
    assert!(events.iter().all(|event| event.session == id));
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
    assert_eq!(h.conversation().messages, conversation);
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
fn a_provider_for_another_endpoint_is_refused() {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(provider, &PLAIN);
    setup.model = binding("elsewhere");
    let Err(error) = Session::start(writer(&store), setup, Box::new(|_| {})) else {
        panic!("a session started on the wrong endpoint");
    };
    assert!(matches!(error, SessionError::WrongEndpoint { .. }));
}

#[test]
fn a_turn_that_ended_in_an_error_blocks_the_next() {
    let mut h = harness(Vec::new());
    h.session
        .submit("Go.".to_owned(), InputSource::Tui)
        .unwrap();
    // A turn the session could not finish: started, never ended.
    h.session.start_turn(1, vec![Seq(3)]).unwrap();
    h.session
        .submit("Again.".to_owned(), InputSource::Tui)
        .unwrap();
    let error = block_on(h.session.run_turn(&CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::TurnOpen(1)));
}

#[test]
fn a_reply_cut_by_the_output_limit_ends_the_turn_as_an_error_and_the_next_message_carries_on() {
    use crate::provider::{StopReason, StreamEvent};
    let mut cut = calls(&[("c1", "read", "{\"path\":\"a.txt\"}")]);
    cut.insert(
        1,
        Scripted::Yield(Ok(StreamEvent::TextDelta("Writing the files.".to_owned()))),
    );
    let stop = cut.len() - 3;
    cut[stop] = Scripted::Yield(Ok(StreamEvent::Stop(StopReason::MaxTokens)));
    let mut h = harness(vec![cut, reply("Done.")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    let bodies = h.bodies();
    let error = bodies.iter().find_map(|body| match body {
        RecordBody::RequestOutcome(outcome) => outcome.error.clone(),
        _ => None,
    });
    assert_eq!(
        error.unwrap().message,
        "The response exceeded the 4096 output token maximum."
    );
    let output = bodies.iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output.clone()),
        _ => None,
    });
    assert!(output.unwrap().truncated_output);
    assert!(!bodies.iter().any(|body| matches!(
        body,
        RecordBody::ToolOutcome(outcome) if outcome.status == crate::record::ToolStatus::Ok
    )));
    assert_eq!(h.say("continue").reason, TurnEnd::Completed);
    let resent = &h.provider.requests()[1].messages;
    assert!(resent.iter().any(|message| message.content.iter().any(
        |block| matches!(block, ContentBlock::Text { text, .. } if text == "Writing the files.")
    )));
}

#[test]
fn a_session_starts_only_on_a_new_writer() {
    let store = Store::new();
    let mut used = writer(&store);
    used.append(RecordBody::Resumed).unwrap();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let Err(error) = Session::start(used, setup(provider, &PLAIN), Box::new(|_| {})) else {
        panic!("a session started on a used writer");
    };
    assert!(matches!(error, SessionError::NotFresh));
}

#[test]
fn a_binding_that_names_no_usable_model_starts_no_session() {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(provider, &PLAIN);
    setup.model.endpoint = "Fake".to_owned();
    let Err(error) = Session::start(writer(&store), setup, Box::new(|_| {})) else {
        panic!("a session started on an invalid binding");
    };
    assert!(
        matches!(error, SessionError::Binding(IdError::Endpoint(ref id)) if id == "Fake"),
        "{error:?}"
    );
    assert_eq!(lines_of(&store), Vec::<String>::new(), "nothing is written");
}
