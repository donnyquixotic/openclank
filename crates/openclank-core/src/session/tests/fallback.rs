//! `fallback_model`: a request the endpoint refused or kept limiting, or
//! that could not reach it, with nothing of a reply accepted, goes once more
//! on the model you named: for the rest of the turn when the endpoint kept
//! limiting it, and otherwise as the session's model, as `/model` would make
//! it.

use std::time::Duration;

use super::delegate::{Delegation, delegating};
use super::fake::failing;
use super::full::holding;
use super::*;
use crate::frontend::{Command, Event, FALLBACK, ModelRole, Retry, Submission};
use crate::provider::{PendingUsage, ProviderError, StreamEvent, UsageSeen};
use crate::record::{Effort, EngineError, ErrorClass, Money, PermissionMode, RequestOutcome};
use crate::session::inbox::Inbound;

const LINE: &str = "Switched to fake/fallback, your fallback model; /model switches back.";

/// The line when the endpoint kept limiting the request.
const TURN_LINE: &str = "Retrying on fake/fallback, your fallback model, for this turn.";

/// The line where `/model` has nothing to switch back.
const SHORT_LINE: &str = "Switched to fake/fallback, your fallback model.";

fn status(code: u16, retry_after: Option<Duration>) -> ProviderError {
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    }
}

/// Every attempt of a request failing with `error`.
fn thrice(error: &ProviderError) -> Vec<Vec<Scripted>> {
    (0..3).map(|_| failing(error.clone())).collect()
}

/// Opens `fallback` as `fake/fallback`, and `others` by their names, each
/// at twice the session model's prices.
fn models(fallback: &Arc<FakeProvider>, others: &[(&str, &Arc<FakeProvider>)]) -> FakeModels {
    let doubled = Prices {
        input: "6".parse().unwrap(),
        output: "30".parse().unwrap(),
        ..prices()
    };
    let others = others
        .iter()
        .map(|(name, provider)| ((*name).to_owned(), Arc::clone(provider)));
    FakeModels {
        models: std::iter::once(("fallback".to_owned(), Arc::clone(fallback)))
            .chain(others)
            .collect(),
        prices: Some(doubled),
        ..FakeModels::default()
    }
}

/// A session whose own model answers with `responses`, opening `models`,
/// with `roles`.
fn opening(responses: Vec<Vec<Scripted>>, models: FakeModels, roles: Roles) -> Harness {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(responses));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let waits = Arc::new(Waits::default());
    let mut setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    setup.models = Arc::new(models);
    setup.roles = roles;
    let session = Session::start(
        writer(&store),
        setup,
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

fn fallback_role(name: &str) -> Roles {
    Roles {
        fallback: Some(name.parse().unwrap()),
        ..Roles::default()
    }
}

/// A session whose own model answers with `responses`, and whose fallback
/// model is `fake/fallback`, answering on `fallback`.
fn with_fallback(responses: Vec<Vec<Scripted>>, fallback: &Arc<FakeProvider>) -> Harness {
    opening(
        responses,
        models(fallback, &[]),
        fallback_role("fake/fallback"),
    )
}

fn lines(h: &Harness) -> Vec<String> {
    lines_of(h.bodies())
}

fn lines_of(bodies: Vec<RecordBody>) -> Vec<String> {
    bodies
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Error(EngineError { class, message }) if class == FALLBACK => Some(message),
            _ => None,
        })
        .collect()
}

/// The model of each request started, and how it ended.
fn requests(h: &Harness) -> Vec<(String, RequestOutcome)> {
    let bodies = h.bodies();
    let started = bodies.iter().filter_map(|body| match body {
        RecordBody::RequestStarted(started) => Some(started.model.clone()),
        _ => None,
    });
    let ended = bodies.iter().filter_map(|body| match body {
        RecordBody::RequestOutcome(outcome) => Some(outcome.clone()),
        _ => None,
    });
    started.zip(ended).collect()
}

#[test]
fn a_refused_or_still_limited_request_goes_once_more_on_the_fallback() {
    let refused = [401, 402, 403, 404]
        .map(|code| (code.to_string(), vec![failing(status(code, None))], LINE));
    let limited = [408, 429, 500, 502, 503, 504, 529]
        .map(|code| (code.to_string(), thrice(&status(code, None)), TURN_LINE));
    let mut cases: Vec<(String, Vec<Vec<Scripted>>, &str)> =
        refused.into_iter().chain(limited).collect();
    let asking = |secs| failing(status(429, Some(Duration::from_secs(secs))));
    cases.extend([
        (
            "a short wait".to_owned(),
            (0..3).map(|_| asking(30)).collect(),
            TURN_LINE,
        ),
        ("a long wait".to_owned(), vec![asking(40)], LINE),
        (
            "a long wait at the last attempt".to_owned(),
            vec![asking(1), asking(1), asking(40)],
            LINE,
        ),
    ]);
    for (case, script, line) in cases {
        let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
        let mut h = with_fallback(script, &fallback);
        assert_eq!(h.say("Go.").reason, TurnEnd::Completed, "{case}");
        assert_eq!(fallback.requests().len(), 1, "{case}");
        assert_eq!(lines(&h), [line], "{case}");
        let moved: &[&str] = if line == LINE {
            &["fake/fallback"]
        } else {
            &[]
        };
        assert_eq!(switches(&h.bodies()), moved, "{case}");
    }
}

/// The attempt each announced wait leads to, and the failure before it.
fn announced(h: &Harness) -> Vec<(u32, ProviderError)> {
    let events = h.events.lock().unwrap();
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Retrying(Retry { attempt, cause, .. }) => Some((*attempt, cause.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn the_fallbacks_waits_count_its_own_attempts_and_name_its_own_failures() {
    let fallback = Arc::new(FakeProvider::new(vec![
        failing(status(503, None)),
        failing(unreachable("127.0.0.1:9")),
        reply("From the fallback."),
    ]));
    let mut h = with_fallback(thrice(&status(429, None)), &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(
        announced(&h),
        [
            (2, status(429, None)),
            (3, status(429, None)),
            (2, status(503, None)),
            (3, unreachable("127.0.0.1:9")),
        ]
    );
}

#[test]
fn an_endpoint_that_asks_for_no_retry_announces_no_wait() {
    let refusing = || vec![failing(status(429, Some(Duration::MAX)))];
    let mut alone = harness(refusing());
    assert_eq!(alone.say("Go.").reason, TurnEnd::Error);
    assert_eq!(announced(&alone), []);
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(refusing(), &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(fallback.requests().len(), 1);
    assert_eq!(announced(&h), []);
    assert!(h.waits.asked.lock().unwrap().is_empty());
}

fn unreachable(address: &str) -> ProviderError {
    ProviderError::Unreachable {
        address: address.to_owned(),
        cause: "connection refused".to_owned(),
    }
}

#[test]
fn a_request_that_cannot_connect_goes_to_the_fallback_after_the_last_attempt() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(thrice(&unreachable("127.0.0.1:11434")), &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(
        (h.provider.requests().len(), fallback.requests().len()),
        (3, 1)
    );
    assert_eq!(lines(&h), [LINE]);
    // The backoff of one second, then two, before the line.
    let waited: Duration = h.waits.asked.lock().unwrap().iter().sum();
    assert_eq!(waited, Duration::from_secs(3));
}

#[test]
fn a_fallback_that_cannot_connect_either_ends_the_turn_with_both_errors() {
    let fallback = Arc::new(FakeProvider::new(thrice(&unreachable("127.0.0.1:8080"))));
    let mut h = with_fallback(thrice(&unreachable("127.0.0.1:11434")), &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    let failed: Vec<(String, String)> = requests(&h)
        .into_iter()
        .map(|(model, outcome)| (model, outcome.error.unwrap().message))
        .collect();
    let own = "couldn't connect to 127.0.0.1:11434: connection refused";
    let its = "couldn't connect to 127.0.0.1:8080: connection refused";
    let expected: Vec<(String, String)> = [("vendor/model", own), ("fallback", its)]
        .into_iter()
        .flat_map(|(model, message)| std::iter::repeat_n((model.to_owned(), message.to_owned()), 3))
        .collect();
    assert_eq!(failed, expected);
    assert_eq!(lines(&h), [LINE]);
}

#[test]
fn a_request_that_cannot_connect_and_has_no_fallback_ends_the_turn_as_before() {
    let mut own = thrice(&unreachable("127.0.0.1:11434"));
    own.push(reply("Never."));
    let mut h = harness(own);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 3);
    assert_eq!(lines(&h), Vec::<String>::new());
}

#[test]
fn a_cancel_during_the_backoff_moves_nothing() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
    let provider = Arc::new(FakeProvider::new(thrice(&unreachable("127.0.0.1:11434"))));
    let waits = Arc::new(Waits {
        forever: true,
        ..Waits::default()
    });
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Go.".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    let sink: EventSink = Box::new(move |event| {
        let line = event.json_line().unwrap();
        if line.contains(r#""type":"request_outcome""#) {
            sender.try_send(Command::Cancel).unwrap();
        } else if line.contains(r#""type":"turn_finished""#) {
            sender.try_send(Command::Quit).unwrap();
        }
    });
    let store = Store::new();
    let mut setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    setup.models = Arc::new(models(&fallback, &[]));
    setup.roles = fallback_role("fake/fallback");
    let session = Session::start(writer(&store), setup, sink).unwrap();
    let last = block_on(session.run(commands, Ending::Interactive, CancellationToken::new()));
    assert_eq!(last.unwrap(), Some(TurnEnd::Cancelled));
    let moved = files::bodies_of(&store)
        .into_iter()
        .any(|body| matches!(body, RecordBody::Error(error) if error.class == FALLBACK));
    assert!(!moved);
    assert_eq!(
        (provider.requests().len(), fallback.requests().len()),
        (1, 0)
    );
}

#[test]
fn nothing_else_goes_to_the_fallback() {
    let mut cases: Vec<(&str, Vec<Vec<Scripted>>)> = vec![
        ("400", vec![failing(status(400, None))]),
        ("413", vec![failing(status(413, None))]),
        ("422", vec![failing(status(422, None))]),
        ("501", vec![failing(status(501, None))]),
    ];
    let dropped = ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    };
    cases.push(("dropped", thrice(&dropped)));
    let unsupported = ProviderError::Unsupported {
        capability: "images".to_owned(),
    };
    cases.push(("unsupported", vec![failing(unsupported)]));
    cases.push(("Esc", vec![fake::cancelled_after("Partial")]));
    for (case, error) in [
        ("402 after", status(402, None)),
        ("503 after", status(503, None)),
        ("dropped after", dropped),
    ] {
        let mut cut = fake::cancelled_after("Partial");
        cut.pop();
        cut.push(Scripted::Yield(Err(error)));
        cases.push((case, vec![cut]));
    }
    for (case, script) in cases {
        let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
        let mut h = with_fallback(script, &fallback);
        assert_ne!(h.say("Go.").reason, TurnEnd::Completed, "{case}");
        assert_eq!(fallback.requests().len(), 0, "{case}");
        assert_eq!(lines(&h), Vec::<String>::new(), "{case}");
    }
}

#[test]
fn a_fallback_that_fails_too_ends_the_turn_with_both_errors() {
    let fallback = Arc::new(FakeProvider::new(vec![failing(status(402, None))]));
    let mut h = with_fallback(vec![failing(status(402, None))], &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    let failed: Vec<(String, ErrorClass)> = requests(&h)
        .into_iter()
        .map(|(model, outcome)| (model, outcome.error.unwrap().class))
        .collect();
    assert_eq!(
        failed,
        [
            ("vendor/model".to_owned(), ErrorClass::Refused),
            ("fallback".to_owned(), ErrorClass::Refused)
        ]
    );
    assert_eq!(lines(&h), [LINE]);
}

#[test]
fn no_fallback_is_tried_when_none_is_set_or_the_model_that_failed_is_it() {
    let mut unset = harness(vec![failing(status(402, None))]);
    assert_eq!(unset.say("Go.").reason, TurnEnd::Error);
    assert_eq!(lines(&unset), Vec::<String>::new());

    let other = Arc::new(FakeProvider::new(vec![reply("Never.")]));
    let mut itself = opening(
        vec![failing(status(402, None))],
        models(&other, &[("vendor/model", &other)]),
        fallback_role("fake/vendor/model"),
    );
    assert_eq!(itself.say("Go.").reason, TurnEnd::Error);
    assert_eq!(lines(&itself), Vec::<String>::new());
    assert_eq!(other.requests().len(), 0);
}

#[test]
fn a_fallback_that_cannot_be_used_says_so_at_the_start_and_is_left_out() {
    let mut h = opening(
        vec![failing(status(402, None))],
        FakeModels::default(),
        fallback_role("fake/missing"),
    );
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(
        compact::errors(&h),
        [
            "fallback_model names fake/missing, which can't be used (`missing` is not in the catalog); there is no fallback."
        ]
    );
}

#[test]
fn a_planner_you_named_does_not_fall_back_and_switches_nothing() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
    let planner = Arc::new(FakeProvider::new(vec![failing(status(402, None))]));
    let roles = Roles {
        planner: Some("fake/planner".parse().unwrap()),
        ..fallback_role("fake/fallback")
    };
    let mut h = opening(
        Vec::new(),
        models(&fallback, &[("planner", &planner)]),
        roles,
    );
    assert_eq!(plan(&mut h).reason, TurnEnd::Error);
    assert_eq!(fallback.requests().len(), 0);
    assert_eq!(switches(&h.bodies()), Vec::<String>::new());
    assert_eq!(lines(&h), Vec::<String>::new());
}

#[test]
fn the_fallback_becomes_the_sessions_model_and_the_records_name_who_answered() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("From the fallback."),
        reply("Again from it."),
    ]));
    let mut h = with_fallback(vec![failing(status(402, None)), reply("Never.")], &fallback);
    let first = h.say("Go.");
    assert_eq!(h.say("Again.").reason, TurnEnd::Completed);
    let answered: Vec<(String, Option<Money>)> = requests(&h)
        .into_iter()
        .map(|(model, outcome)| (model, outcome.cost_usd))
        .collect();
    // 1000 input and 20 output tokens: at twice the prices on the fallback.
    let cost = |usd: &str| Some(usd.parse().unwrap());
    assert_eq!(
        answered,
        [
            ("vendor/model".to_owned(), cost("0")),
            ("fallback".to_owned(), cost("0.0066")),
            ("fallback".to_owned(), cost("0.0066")),
        ]
    );
    assert_eq!(Some(first.cost_usd.usd), cost("0.0066"));
    assert_eq!(lines(&h), [LINE], "said once");
    let models: Vec<String> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(format!("turn on {}", started.model)),
            RecordBody::Model(set) => Some(format!("switch to {}", set.model)),
            _ => None,
        })
        .collect();
    assert_eq!(
        models,
        [
            "turn on fake/vendor/model",
            "switch to fake/fallback",
            "turn on fake/fallback"
        ]
    );
}

#[test]
fn a_limited_request_moves_the_rest_of_its_turn_and_the_next_starts_on_your_model() {
    let fallback = Arc::new(FakeProvider::new(vec![
        calls(&[("c1", "nothing", "{}")]),
        reply("From the fallback."),
        reply("Never."),
    ]));
    let mut own = thrice(&status(429, None));
    own.push(reply("From yours."));
    let mut h = with_fallback(own, &fallback);
    let first = h.say("Go.");
    let second = h.say("Again.");
    assert_eq!(
        (first.reason, second.reason),
        (TurnEnd::Completed, TurnEnd::Completed)
    );
    let asked: Vec<String> = requests(&h).into_iter().map(|(model, _)| model).collect();
    let own = "vendor/model";
    assert_eq!(asked, [own, own, own, "fallback", "fallback", own]);
    // The call and the reply at the fallback's prices, twice the session's.
    assert_eq!(first.cost_usd.usd, "0.0135".parse().unwrap());
    assert_eq!(second.cost_usd.usd, "0.0033".parse().unwrap());
    assert_eq!(lines(&h), [TURN_LINE]);
    assert_eq!(switches(&h.bodies()), Vec::<String>::new());
}

#[test]
fn a_later_turn_moves_again_and_the_session_with_it_once_refused() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("One."),
        reply("Two."),
        reply("Three."),
        reply("Four."),
    ]));
    let mut own = thrice(&status(529, None));
    own.extend(thrice(&status(529, None)));
    own.extend([failing(status(401, None)), reply("Never.")]);
    let mut h = with_fallback(own, &fallback);
    for input in ["a", "b", "c", "d"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(
        (h.provider.requests().len(), fallback.requests().len()),
        (7, 4)
    );
    assert_eq!(lines(&h), [TURN_LINE, TURN_LINE, LINE]);
    assert_eq!(switches(&h.bodies()), ["fake/fallback"]);
}

#[test]
fn a_fallback_that_is_limited_too_makes_its_own_attempts_and_ends_the_turn() {
    let fallback = Arc::new(FakeProvider::new(thrice(&status(429, None))));
    let mut h = with_fallback(thrice(&status(429, None)), &fallback);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(
        (h.provider.requests().len(), fallback.requests().len()),
        (3, 3)
    );
    assert_eq!(lines(&h), [TURN_LINE]);
}

#[test]
fn a_session_resumed_after_a_limited_turn_comes_back_on_its_own_model() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(thrice(&status(429, None)), &fallback);
    h.say("Go.");
    assert_eq!(fallback.requests().len(), 1);
    assert_eq!(resumed_model(h), "fake/vendor/model");
}

#[test]
fn a_resumed_session_comes_back_on_the_fallback() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(vec![failing(status(402, None))], &fallback);
    h.say("Go.");
    assert_eq!(resumed_model(h), "fake/fallback");
}

/// The model the launcher resumes `h`'s session on.
fn resumed_model(h: Harness) -> String {
    let store = h.store.clone();
    drop(h);
    let id = store
        .session_dir()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let model = Conversation::of(&opened.records).unwrap().model;
    model.unwrap().to_string()
}

#[test]
fn a_failure_after_the_switch_ends_the_turn() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("From the fallback."),
        failing(status(402, None)),
        reply("Never."),
    ]));
    let mut h = with_fallback(vec![failing(status(402, None)), reply("Never.")], &fallback);
    h.say("Go.");
    assert_eq!(h.say("Again.").reason, TurnEnd::Error);
    assert_eq!(
        (h.provider.requests().len(), fallback.requests().len()),
        (1, 2)
    );
    assert_eq!(lines(&h), [LINE]);
}

/// [`commanded_before`] the session's own model refuses the request.
fn commanded_before_falling_back(during: Command) -> (Vec<Binding>, String, [usize; 3]) {
    let fallback = Arc::new(FakeProvider::new(vec![reply("One."), reply("Two.")]));
    commanded_before(&fallback, vec![failing(status(402, None))], during)
}

/// Runs two turns, the session's own model answering the first's request
/// with `failed` after `during` arrived: the switches recorded, the line
/// said, and how many requests the session's model, `fallback` and
/// `fake/other` got.
fn commanded_before(
    fallback: &Arc<FakeProvider>,
    mut failed: Vec<Vec<Scripted>>,
    during: Command,
) -> (Vec<Binding>, String, [usize; 3]) {
    let other = Arc::new(FakeProvider::new(vec![reply("From yours.")]));
    failed.push(reply("From your own."));
    let provider = Arc::new(FakeProvider::new(failed));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(models(
        fallback,
        &[("other", &other), ("vendor/model", &provider)],
    ));
    setup.roles = fallback_role("fake/fallback");
    let say = |text: &str| {
        Command::Submit(Submission {
            text: text.to_owned(),
            source: InputSource::Tui,
        })
    };
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender.try_send(say("Go.")).unwrap();
    let mut during = Some(during);
    let mut after = vec![Command::Quit, say("Again.")];
    let sink: EventSink = Box::new(move |event| {
        let line = event.json_line().unwrap();
        let next = if line.contains(r#""type":"request_started""#) {
            during.take()
        } else if line.contains(r#""type":"turn_finished""#) {
            after.pop()
        } else {
            None
        };
        if let Some(command) = next {
            sender.try_send(command).unwrap();
        }
    });
    let store = Store::new();
    let session = Session::start(writer(&store), setup, sink).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    let [line] = lines_of(bodies.clone()).try_into().unwrap();
    let switched = bodies
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::Model(set) => Some(set.model),
            _ => None,
        })
        .collect();
    let asked = [&provider, fallback, &other].map(|model| model.requests().len());
    (switched, line, asked)
}

#[test]
fn a_model_you_switch_to_while_the_turn_runs_still_takes_over_at_the_next() {
    let other = Binding {
        model: "other".to_owned(),
        ..binding("fake")
    };
    let (switched, line, asked) = commanded_before_falling_back(Command::SetModel(other.clone()));
    assert_eq!(switched, [other]);
    assert_eq!(line, SHORT_LINE);
    assert_eq!(asked, [1, 1, 1]);
}

#[test]
fn what_you_set_while_a_limited_turn_runs_takes_over_at_the_next() {
    let limited = || thrice(&status(429, None));
    let reasoning = || Arc::new(FakeProvider::reasoning(vec![reply("One.")]));
    let other = Binding {
        model: "other".to_owned(),
        ..binding("fake")
    };
    let picked = commanded_before(&reasoning(), limited(), Command::SetModel(other.clone()));
    assert_eq!(picked, (vec![other], TURN_LINE.to_owned(), [3, 1, 1]));
    let high = Binding {
        effort: Some(Effort::High),
        ..binding("fake")
    };
    let fallback = reasoning();
    let command = Command::SetEffort(Some(Effort::High));
    let set = commanded_before(&fallback, limited(), command);
    assert_eq!(set, (vec![high], TURN_LINE.to_owned(), [4, 1, 0]));
    assert_eq!(fallback.requests()[0].effort, None, "the turn's own");
}

#[test]
fn the_fallback_you_switch_to_before_the_failure_is_recorded_once_and_stays() {
    let picked = Binding {
        model: "fallback".to_owned(),
        ..binding("fake")
    };
    let (switched, line, asked) = commanded_before_falling_back(Command::SetModel(picked.clone()));
    assert_eq!(switched, [picked]);
    assert_eq!(line, LINE);
    assert_eq!(asked, [1, 2, 0]);
}

#[test]
fn exec_is_told_of_the_switch_without_a_command_it_lacks() {
    for (failed, line) in [
        (vec![failing(status(402, None))], SHORT_LINE),
        (thrice(&status(429, None)), TURN_LINE),
    ] {
        assert_eq!(lines_in_exec(failed), [line]);
    }
}

/// The lines `exec` is told when the session's own model answers with
/// `failed` and the turn goes on.
fn lines_in_exec(failed: Vec<Vec<Scripted>>) -> Vec<String> {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(failed, &fallback);
    h.session
        .submit("Go.".to_owned(), InputSource::ExecArg)
        .unwrap();
    let store = h.store.clone();
    let (_, commands) = tokio::sync::mpsc::channel(1);
    let ended = h
        .session
        .run(commands, Ending::Exec, CancellationToken::new());
    assert_eq!(block_on(ended).unwrap(), Some(TurnEnd::Completed));
    lines_of(files::bodies_of(&store))
}

#[test]
fn an_effort_you_set_while_the_turn_runs_goes_to_the_fallback() {
    let high = |model: &str| Binding {
        model: model.to_owned(),
        effort: Some(Effort::High),
        ..binding("fake")
    };
    let (switched, line, asked) =
        commanded_before_falling_back(Command::SetEffort(Some(Effort::High)));
    assert_eq!(switched, [high("vendor/model"), high("fallback")]);
    assert_eq!(line, LINE);
    assert_eq!(asked, [1, 2, 0]);
}

#[test]
fn a_plan_on_the_sessions_model_switches_it_like_any_turn() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("1. Add x.")]));
    let mut h = with_fallback(vec![failing(status(402, None))], &fallback);
    let finished = plan(&mut h);
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(switches(&h.bodies()), ["fake/fallback"]);
}

#[test]
fn a_limited_plan_moves_its_turn_alone() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("1. Add x."), reply("Never.")]));
    let mut own = thrice(&status(429, None));
    own.push(reply("From yours."));
    let mut h = with_fallback(own, &fallback);
    assert_eq!(plan(&mut h).reason, TurnEnd::Completed);
    assert_eq!(h.say("Again.").reason, TurnEnd::Completed);
    assert_eq!(
        (h.provider.requests().len(), fallback.requests().len()),
        (4, 1)
    );
    assert_eq!(lines(&h), [TURN_LINE]);
    assert_eq!(switches(&h.bodies()), Vec::<String>::new());
}

/// Runs `/plan`'s turn.
fn plan(h: &mut Harness) -> TurnFinished {
    let command = Command::Plan("Plan: add x".to_owned());
    h.session.handle(Inbound::Command(command), None).unwrap();
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap()
}

/// The models `bodies` switch the session to.
fn switches(bodies: &[RecordBody]) -> Vec<String> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Model(set) => Some(set.model.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_fallback_keeps_the_effort_and_gets_no_provider_state_from_another_endpoint() {
    let spare = Arc::new(FakeProvider::reasoning(vec![reply("From the spare.")]).on("spare"));
    let mut h = opening(
        vec![fake::with_state(reply("One.")), failing(status(402, None))],
        models(&spare, &[]),
        fallback_role("spare/fallback"),
    );
    h.session.implementer.effort = Some(Effort::High);
    h.say("a");
    assert_eq!(h.say("b").reason, TurnEnd::Completed);
    let [sent] = spare.requests().try_into().unwrap();
    assert_eq!(sent.effort, Some(Effort::High));
    let states = |messages: &[Message]| {
        messages
            .iter()
            .flat_map(|message| &message.content)
            .filter(|block| matches!(block, ContentBlock::Opaque { .. }))
            .count()
    };
    assert_eq!(states(&sent.messages), 0);
    assert_eq!(states(&h.provider.requests()[1].messages), 1, "its own");
}

#[test]
fn a_limited_turn_takes_its_effort_to_the_fallback() {
    let fallback = Arc::new(FakeProvider::reasoning(vec![reply("From the fallback.")]));
    let mut h = with_fallback(thrice(&status(429, None)), &fallback);
    h.session.implementer.effort = Some(Effort::High);
    h.say("Go.");
    let [sent] = fallback.requests().try_into().unwrap();
    assert_eq!(sent.effort, Some(Effort::High));
}

#[test]
fn a_fallback_without_reasoning_is_sent_no_effort_and_the_session_keeps_it() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(vec![failing(status(402, None))], &fallback);
    h.session.implementer.effort = Some(Effort::High);
    h.say("Go.");
    assert_eq!(fallback.requests()[0].effort, None);
    let kept = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::Model(set) => Some(set.model.effort),
        _ => None,
    });
    assert_eq!(kept, Some(Some(Effort::High)));
}

#[test]
fn a_fallback_with_a_smaller_window_compacts_first_on_itself() {
    let fallback = Arc::new(
        FakeProvider::new(vec![reply("The summary."), reply("Four.")]).with_window(64_000, 4096),
    );
    let mut h = with_fallback(
        vec![
            reply("One."),
            reply("Two."),
            holding(reply("Three."), 100_000),
            failing(status(402, None)),
        ],
        &fallback,
    );
    for input in ["a", "b", "c", "d"] {
        assert_eq!(h.say(input).reason, TurnEnd::Completed, "{input}");
    }
    assert_eq!(compact::compacted(&h).len(), 1);
    let sent = fallback.requests();
    assert_eq!(sent.len(), 2);
    assert!(compact::first_text(sent[0].messages.last().unwrap()).starts_with("Summarize"));
}

#[test]
fn a_fallback_that_would_pass_the_spending_limit_does_not_start() {
    // Each failure reports the 1000 tokens it read: $0.003.
    let costly = |code| {
        vec![
            Scripted::Yield(Ok(StreamEvent::Started { response_id: None })),
            Scripted::Yield(Ok(StreamEvent::Usage {
                usage: PendingUsage {
                    input: Some(1000),
                    ..PendingUsage::default()
                },
                is_final: false,
            })),
            Scripted::Yield(Err(status(code, None))),
        ]
    };
    for (code, attempts, limit) in [(402, 1, "0.003"), (429, 3, "0.009")] {
        let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
        let own = (0..attempts).map(|_| costly(code)).collect();
        let mut h = with_fallback(own, &fallback);
        h.session = h.session.with_spend_limit(limit.parse().ok());
        assert_eq!(h.say("Go.").reason, TurnEnd::Error, "{code}");
        assert_eq!(h.provider.requests().len(), attempts, "{code}");
        assert_eq!(lines(&h), Vec::<String>::new(), "{code}");
        assert_eq!(fallback.requests().len(), 0, "{code}");
    }
}

#[test]
fn an_agents_fallback_moves_that_agent_alone() {
    // `/model` wouldn't switch the agent back.
    let refused = vec![failing(status(402, None))];
    agent_falls_back(refused, SHORT_LINE, &["fake/fallback"]);
    agent_falls_back(thrice(&status(429, None)), TURN_LINE, &[]);
}

/// Runs an agent whose own model answers with `failed`: its session says
/// `line` and records the switches `moved`, and its parent's says and
/// records nothing.
fn agent_falls_back(failed: Vec<Vec<Scripted>>, line: &str, moved: &[&str]) {
    // The agent's second request goes straight to the fallback.
    let agents = Arc::new(FakeProvider::new(failed));
    let fallback = Arc::new(FakeProvider::new(vec![
        calls(&[("c1", "nothing", "{}")]),
        reply("Found it."),
    ]));
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..fallback_role("fake/fallback")
    };
    let mut d = Delegation::with(
        &[],
        vec![delegating("worker", "Find it."), reply("Started.")],
        PermissionMode::Ask,
        None,
        models(&fallback, &[("agents", &agents)]),
        roles,
    );
    d.say("Find it.");
    d.finish_agents();
    let (parent, child) = d.records();
    let said = |records: &[Record]| -> Vec<String> {
        records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::Error(error) if error.class == FALLBACK => Some(error.message.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(said(&parent), Vec::<String>::new());
    assert_eq!(said(&child), [line]);
    assert!(parent.iter().any(|record| matches!(
        &record.body,
        RecordBody::AgentReport(report) if report.text == "Found it."
    )));
    let switched = |records: Vec<Record>| {
        let bodies: Vec<_> = records.into_iter().map(|record| record.body).collect();
        switches(&bodies)
    };
    assert_eq!(switched(parent), Vec::<String>::new());
    assert_eq!(switched(child), moved);
    assert_eq!(d.session.implementer.model.to_string(), "fake/vendor/model");
}

/// Runs `/goal ship it` as `exec` does on a session whose own model
/// refuses the first turn's request and moves it to `fake/fallback`, with
/// `roles.judge` set to `fake/judge` when `judge_role` says; how many
/// requests the session's model, the fallback and the judge role got.
fn judged_after_falling_back(judge_role: bool) -> (usize, usize, usize) {
    let met = || reply("met: it shipped");
    let fallback = Arc::new(FakeProvider::new(vec![reply("Shipped."), met()]));
    let judge = Arc::new(FakeProvider::new(vec![met()]));
    let roles = Roles {
        judge: judge_role.then(|| "fake/judge".parse().unwrap()),
        ..fallback_role("fake/fallback")
    };
    let h = opening(
        vec![failing(status(402, None)), met()],
        models(&fallback, &[("judge", &judge)]),
        roles,
    );
    let provider = Arc::clone(&h.provider);
    pursue(h);
    (
        provider.requests().len(),
        fallback.requests().len(),
        judge.requests().len(),
    )
}

/// Runs `/goal ship it` on `h` as `exec` does, to its end; what it recorded.
fn pursue(h: Harness) -> Vec<RecordBody> {
    let (sender, commands) = tokio::sync::mpsc::channel(1);
    let goal = Submission {
        text: "ship it".to_owned(),
        source: InputSource::Tui,
    };
    sender.try_send(Command::SetGoal(goal)).unwrap();
    drop(sender);
    let store = h.store.clone();
    block_on(
        h.session
            .run(commands, Ending::Exec, CancellationToken::new()),
    )
    .unwrap();
    files::bodies_of(&store)
}

#[test]
fn after_a_turn_on_the_fallback_a_judge_without_a_role_of_its_own_runs_there_too() {
    assert_eq!(judged_after_falling_back(false), (1, 2, 0));
    assert_eq!(judged_after_falling_back(true), (1, 1, 1));
}

#[test]
fn a_limited_goal_turn_is_judged_on_the_fallback_and_the_next_runs_on_your_model() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("Halfway."),
        reply("not met: not shipped yet"),
        reply("Never."),
        reply("met: never"),
    ]));
    let mut own = thrice(&status(429, None));
    own.extend([reply("Shipped."), reply("met: it shipped")]);
    let bodies = pursue(with_fallback(own, &fallback));
    let asked: Vec<&str> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::RequestStarted(started) => Some(started.model.as_str()),
            _ => None,
        })
        .collect();
    let own = "vendor/model";
    assert_eq!(asked, [own, own, own, "fallback", "fallback", own, own]);
    assert_eq!(switches(&bodies), Vec::<String>::new());
    assert_eq!(lines_of(bodies), [TURN_LINE]);
}

#[test]
fn a_later_step_falls_back_with_the_calls_answered_once() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("Done.")]));
    let mut h = with_fallback(
        vec![
            calls(&[("c1", "nothing", "{}")]),
            failing(status(402, None)),
        ],
        &fallback,
    );
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    let outcomes = h
        .bodies()
        .into_iter()
        .filter(|body| matches!(body, RecordBody::ToolOutcome(_)))
        .count();
    assert_eq!((h.provider.requests().len(), outcomes), (2, 1));
    let [sent] = fallback.requests().try_into().unwrap();
    let results = sent
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter(|block| matches!(block, ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "c1"))
        .count();
    assert_eq!(results, 1);
}

#[test]
fn an_agents_failure_is_its_error_not_the_line_that_moved_it() {
    let mut h = harness(vec![failing(status(402, None))]);
    let finished = h.say("Go.");
    h.session.refuse(Refusal::Fallback, LINE).unwrap();
    let said = crate::session::delegate::ending(&h.session, &finished);
    assert!(
        said.starts_with("The agent failed: the endpoint answered 402"),
        "{said}"
    );
}

#[test]
fn a_cancel_that_comes_with_the_refusal_moves_nothing() {
    let cancel = CancellationToken::new();
    let cancelled = cancel.clone();
    let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
    let provider = Arc::new(FakeProvider::new(vec![failing(status(402, None))]));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(models(&fallback, &[]));
    setup.roles = fallback_role("fake/fallback");
    // Esc lands as the refusal is written.
    let sink = Box::new(move |event: Event| {
        if let EventKind::Record(appended) = &event.kind
            && matches!(&appended.record.body, RecordBody::RequestOutcome(outcome) if outcome.error.is_some())
        {
            cancelled.cancel();
        }
    });
    let mut session = Session::start(writer(&store), setup, sink).unwrap();
    session.submit("Go.".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run_turn(&cancel)).unwrap();
    let moved = files::bodies_of(&store)
        .into_iter()
        .any(|body| matches!(body, RecordBody::Error(error) if error.class == FALLBACK));
    assert!(!moved);
    assert_eq!(fallback.requests().len(), 0);
}

/// Sets the fallback model as `/config` does between turns.
fn set_fallback(h: &mut Harness, name: Option<&str>) {
    let command = Command::SetRole {
        role: ModelRole::Fallback,
        model: name.map(|name| name.parse().unwrap()),
    };
    h.session.handle(Inbound::Command(command), None).unwrap();
}

#[test]
fn a_fallback_set_or_cleared_in_the_session_applies_to_the_next_request() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("From the fallback."),
        reply("Never."),
    ]));
    let refused = || failing(status(402, None));
    let own = Arc::new(FakeProvider::new(vec![refused()]));
    let mut h = opening(
        vec![refused(), refused()],
        models(&fallback, &[("vendor/model", &own)]),
        Roles::default(),
    );
    assert_eq!(h.say("One.").reason, TurnEnd::Error);
    set_fallback(&mut h, Some("fake/fallback"));
    assert_eq!(h.say("Two.").reason, TurnEnd::Completed);
    assert_eq!(lines(&h), [LINE]);
    h.session.set_model(binding("fake")).unwrap();
    set_fallback(&mut h, None);
    assert_eq!(h.say("Three.").reason, TurnEnd::Error);
    assert_eq!(fallback.requests().len(), 1);
}

#[test]
fn a_fallback_set_in_the_session_that_cannot_be_used_leaves_the_one_before() {
    let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
    let mut h = with_fallback(vec![failing(status(402, None))], &fallback);
    set_fallback(&mut h, Some("fake/missing"));
    assert_eq!(
        compact::errors(&h),
        [
            "fallback_model names fake/missing, which can't be used (`missing` is not in the catalog); this session keeps what it had."
        ]
    );
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(fallback.requests().len(), 1);
}
