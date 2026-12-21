//! `fallback_model`: a request the endpoint refused or kept limiting, with
//! nothing of a reply accepted, goes once more on the model you named, and
//! the rest of that turn runs there; the next turn tries the session's own
//! model first again.

use std::time::Duration;

use super::delegate::{Delegation, delegating};
use super::fake::failing;
use super::full::holding;
use super::*;
use crate::frontend::{Command, FALLBACK};
use crate::provider::{PendingUsage, ProviderError, StreamEvent, UsageSeen};
use crate::record::{Effort, EngineError, ErrorClass, Money, PermissionMode, RequestOutcome};
use crate::session::inbox::Inbound;

const LINE: &str = "Retrying on fake/fallback, your fallback model, for this turn.";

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
    h.bodies()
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
    let mut cases: Vec<(String, Vec<Vec<Scripted>>)> = [401, 402, 403, 404]
        .map(|code| (code.to_string(), vec![failing(status(code, None))]))
        .into();
    for code in [408, 429, 500, 502, 503, 504, 529] {
        cases.push((code.to_string(), thrice(&status(code, None))));
    }
    let too_long = status(429, Some(Duration::from_secs(40)));
    cases.push(("a long wait".to_owned(), vec![failing(too_long)]));
    for (case, script) in cases {
        let fallback = Arc::new(FakeProvider::new(vec![reply("From the fallback.")]));
        let mut h = with_fallback(script, &fallback);
        assert_eq!(h.say("Go.").reason, TurnEnd::Completed, "{case}");
        assert_eq!(fallback.requests().len(), 1, "{case}");
        assert_eq!(lines(&h), [LINE], "{case}");
    }
}

#[test]
fn nothing_else_goes_to_the_fallback() {
    let mut cases: Vec<(&str, Vec<Vec<Scripted>>)> = vec![
        ("400", vec![failing(status(400, None))]),
        ("413", vec![failing(status(413, None))]),
        ("422", vec![failing(status(422, None))]),
        ("501", vec![failing(status(501, None))]),
    ];
    let unreachable = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    cases.push(("unreachable", thrice(&unreachable)));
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
    for code in [402, 503] {
        let mut cut = fake::cancelled_after("Partial");
        cut.pop();
        cut.push(Scripted::Yield(Err(status(code, None))));
        cases.push((
            if code == 402 {
                "402 after"
            } else {
                "503 after"
            },
            vec![cut],
        ));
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
fn the_planner_does_not_fall_back() {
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
    h.session
        .handle(
            Inbound::Command(Command::Plan("Plan: add x".to_owned())),
            None,
        )
        .unwrap();
    let finished = block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(finished.reason, TurnEnd::Error);
    assert_eq!(fallback.requests().len(), 0);
}

#[test]
fn the_next_turn_tries_the_session_model_first_and_the_records_name_who_answered() {
    let fallback = Arc::new(FakeProvider::new(vec![
        reply("From the fallback."),
        reply("Not the session's."),
    ]));
    let mut h = with_fallback(
        vec![failing(status(402, None)), reply("Mine again.")],
        &fallback,
    );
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
            ("vendor/model".to_owned(), cost("0.0033")),
        ]
    );
    assert_eq!(Some(first.cost_usd.usd), cost("0.0066"));
    let turn_models: Vec<String> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.model.to_string()),
            RecordBody::Model(_) => Some("a switch".to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(turn_models, ["fake/vendor/model"; 2]);
    let store = h.store.clone();
    drop(h);
    let resumed = resume::resume(&store, vec![reply("Back on mine.")]);
    assert!(
        !resumed
            .bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::Model(_)))
    );
    assert!(
        resumed
            .conversation()
            .messages
            .iter()
            .any(|message| message.content
                == [ContentBlock::Text {
                    text: "From the fallback.".to_owned()
                }])
    );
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
    // The refusal reports the 1000 tokens it read: $0.003.
    let costly = vec![
        Scripted::Yield(Ok(StreamEvent::Started { response_id: None })),
        Scripted::Yield(Ok(StreamEvent::Usage {
            usage: PendingUsage {
                input: Some(1000),
                ..PendingUsage::default()
            },
            is_final: false,
        })),
        Scripted::Yield(Err(status(402, None))),
    ];
    let fallback = Arc::new(FakeProvider::new(vec![reply("Never.")]));
    let mut h = with_fallback(vec![costly], &fallback);
    h.session = h.session.with_spend_limit("0.003".parse().ok());
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(lines(&h), Vec::<String>::new());
    assert_eq!(fallback.requests().len(), 0);
}

#[test]
fn an_agents_turn_falls_back_and_the_session_model_stays() {
    let agents = Arc::new(FakeProvider::new(vec![failing(status(402, None))]));
    let fallback = Arc::new(FakeProvider::new(vec![reply("Found it.")]));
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
    let said = |records: &[Record]| {
        records
            .iter()
            .filter(|record| {
                matches!(&record.body, RecordBody::Error(error) if error.class == FALLBACK)
            })
            .count()
    };
    assert_eq!((said(&parent), said(&child)), (0, 1));
    assert!(parent.iter().any(|record| matches!(
        &record.body,
        RecordBody::AgentReport(report) if report.text == "Found it."
    )));
    assert!(
        !parent
            .iter()
            .any(|record| matches!(record.body, RecordBody::Model(_)))
    );
}
