//! What a turn spends, and how a request that fails or is cancelled ends it.

use super::*;
use crate::provider::{ProviderError, RefusedReason, StreamEvent, UsageSeen};
use crate::record::{Accounting, ErrorClass, Money, RequestOutcome, RequestStatus};
use fake::{cancelled_after, failing};

fn money(text: &str) -> Money {
    text.parse().unwrap()
}

/// What a request reserves in these tests: see `prices`.
const RESERVATION: &str = "0.06444";

fn outcomes(h: &Harness) -> Vec<RequestOutcome> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::RequestOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

fn reservations(h: &Harness) -> Vec<RequestReservedView> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::RequestReserved(reserved) => Some(RequestReservedView {
                reservation: reserved.reservation_usd,
                remaining: reserved.budget_remaining_usd,
                output_limit: reserved.output_limit,
            }),
            _ => None,
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct RequestReservedView {
    reservation: Money,
    remaining: Option<Money>,
    output_limit: u32,
}

#[test]
fn a_completed_request_is_charged_its_reported_usage() {
    let mut h = harness(vec![reply("Done.")]);
    let finished = h.say("Go.");
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.status, RequestStatus::Completed);
    assert_eq!(outcome.accounting, Accounting::Settled);
    // 1000 × 3 + 20 × 15 millionths.
    assert_eq!(outcome.cost_usd.charged, money("0.0033"));
    assert_eq!(outcome.cost_usd.uncertain, Money::ZERO);
    assert_eq!(finished.cost_usd, outcome.cost_usd);
    assert_eq!(finished.usage, outcome.usage);
    assert_eq!(
        reservations(&h),
        [RequestReservedView {
            reservation: money(RESERVATION),
            remaining: None,
            output_limit: fake::MAX_OUTPUT,
        }]
    );
}

#[test]
fn the_budget_ends_a_turn_before_a_request_it_cannot_cover_leaves() {
    // Enough for one reservation; after the first step's charge, not for a
    // second.
    let options = Options {
        budget: Some("0.065"),
        ..PLAIN
    };
    let mut h = harness_with(
        vec![calls(&[("c1", "read", "{}")]), reply("unreachable")],
        &options,
    );
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Budget);
    assert_eq!(finished.steps, 1);
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(
        reservations(&h),
        [RequestReservedView {
            reservation: money(RESERVATION),
            remaining: Some(money("0.065")),
            output_limit: fake::MAX_OUTPUT,
        }]
    );

    let options = Options {
        budget: Some("0.0644"),
        ..PLAIN
    };
    let mut h = harness_with(Vec::new(), &options);
    let finished = h.say("Go.");
    assert_eq!((finished.reason, finished.steps), (TurnEnd::Budget, 0));
    assert_eq!(reservations(&h), []);
}

#[test]
fn a_cancelled_request_keeps_what_arrived_and_its_whole_reservation() {
    let mut h = harness(vec![cancelled_after("Half an ans")]);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.status, RequestStatus::Cancelled);
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.accounting, Accounting::Uncertain);
    assert_eq!(outcome.cost_usd.uncertain, money(RESERVATION));
    assert_eq!(finished.cost_usd, outcome.cost_usd);
    let output = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let output = output.unwrap();
    assert!(output.partial);
    assert_eq!(
        h.replay().conversation.len(),
        2,
        "the partial answer is kept"
    );
}

#[test]
fn a_failed_request_ends_the_turn_by_what_its_failure_proves() {
    let transmitted = ProviderError::Status {
        code: 503,
        retry_after: None,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    };
    // Retried as far as the policy allows, every attempt failing alike.
    let mut h = harness((0..3).map(|_| failing(transmitted.clone())).collect());
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Error);
    let attempts = outcomes(&h);
    assert_eq!(attempts.len(), 3);
    for outcome in attempts {
        assert_eq!(outcome.status, RequestStatus::Error);
        assert_eq!(outcome.error.unwrap().class, ErrorClass::Retryable);
        assert_eq!(outcome.accounting, Accounting::Uncertain);
        assert_eq!(outcome.cost_usd.uncertain, money(RESERVATION));
    }
    assert!(
        !h.bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::ModelOutput(_)))
    );

    let unsent = ProviderError::Refused {
        reason: RefusedReason::CredentialInRequest,
    };
    let mut h = harness(vec![failing(unsent)]);
    h.say("Go.");
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.error.unwrap().class, ErrorClass::Final);
    assert_eq!(outcome.accounting, Accounting::Released);
    assert_eq!(outcome.cost_usd, Cost::default());
}

#[test]
fn provider_state_carrying_a_credential_ends_the_turn() {
    let opaque = ContentBlock::Opaque {
        protocol: crate::provider::Protocol::OpenAiCompatible,
        payload: json!({ "state": KNOWN }),
    };
    let mut script = reply("Fine.");
    script.insert(1, Scripted::Yield(Ok(StreamEvent::Opaque(opaque))));
    let mut h = harness(vec![script]);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Error);
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.status, RequestStatus::Error);
    assert_eq!(outcome.error.unwrap().class, ErrorClass::Final);
    // The usage was reported, so the attempt is charged.
    assert_eq!(outcome.accounting, Accounting::Settled);
    assert!(h.lines().iter().all(|line| !line.contains(KNOWN)));
}

/// A response whose provider state carries a credential, then `ending`.
fn refused_state_then(ending: Scripted) -> Vec<Scripted> {
    let opaque = ContentBlock::Opaque {
        protocol: crate::provider::Protocol::OpenAiCompatible,
        payload: json!({ "state": KNOWN }),
    };
    let mut script = reply("Fine.");
    script.truncate(2);
    script.push(Scripted::Yield(Ok(StreamEvent::Opaque(opaque))));
    script.push(ending);
    script
}

#[test]
fn provider_state_carrying_a_credential_ends_the_turn_however_the_stream_ends() {
    let transport = ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    };
    for ending in [Scripted::Yield(Err(transport)), Scripted::Cancel] {
        let mut h = harness(vec![refused_state_then(ending)]);
        let finished = h.say("Go.");
        assert_eq!(finished.reason, TurnEnd::Error);
        let [outcome] = outcomes(&h).try_into().unwrap();
        assert_eq!(outcome.status, RequestStatus::Error);
        assert_eq!(outcome.error.unwrap().class, ErrorClass::Final);
        // What the attempt cost stands: it was sent and no usage came back.
        assert_eq!(outcome.accounting, Accounting::Uncertain);
        assert_eq!(outcome.cost_usd.uncertain, money(RESERVATION));
        assert!(h.lines().iter().all(|line| !line.contains(KNOWN)));
    }
}

#[test]
fn a_turn_cancelled_before_its_step_sends_nothing_and_spends_nothing() {
    let mut h = harness(Vec::new());
    h.session
        .submit("Go.".to_owned(), InputSource::Tui)
        .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let finished = block_on(h.session.run_turn(&cancel)).unwrap();
    assert_eq!((finished.reason, finished.steps), (TurnEnd::Cancelled, 0));
    assert_eq!(finished.cost_usd, Cost::default());
    assert_eq!(reservations(&h), []);
    assert_eq!(h.provider.requests().len(), 0);
}

#[test]
fn a_settled_stream_is_not_polled_again() {
    let mut done = reply("Done.");
    done.push(Scripted::Unreachable);
    let broken = vec![
        // Text before `Started` breaks the protocol.
        Scripted::Yield(Ok(StreamEvent::TextDelta("early".to_owned()))),
        Scripted::Unreachable,
    ];
    let mut h = harness(vec![done, broken]);
    assert_eq!(h.say("One.").reason, TurnEnd::Completed);
    assert_eq!(h.say("Two.").reason, TurnEnd::Error);
}

#[test]
fn an_output_limit_past_the_models_ends_the_turn_before_anything_is_reserved() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::with_limit_extra(Vec::new(), 1));
    // Known here, so the writer's own pass, and only that pass, redacts it.
    let mut session = Session::start(
        writer_knowing(&fs, &["4097 tokens"]),
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap();
    session.submit("Go.".to_owned(), InputSource::Tui).unwrap();
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(finished.reason, TurnEnd::Error);
    let records: Vec<Record> = lines_of(&fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let errors: Vec<&Record> = records
        .iter()
        .filter(|record| matches!(record.body, RecordBody::Error(_)))
        .collect();
    let [error] = &errors[..] else {
        panic!("expected one error record, got {errors:?}");
    };
    let RecordBody::Error(body) = &error.body else {
        unreachable!();
    };
    assert_eq!(body.class, "unsupported");
    assert_eq!(
        body.message,
        "the output limit of [REDACTED:credential] passes the model's 4096"
    );
    assert!(error.redacted);
    assert!(
        records
            .iter()
            .all(|record| !matches!(record.body, RecordBody::RequestReserved(_)))
    );
    assert_eq!(provider.requests(), Vec::new());
}
