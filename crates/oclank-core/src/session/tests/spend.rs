//! What a turn spends, and how a request that fails or is cancelled ends it.

use super::*;
use crate::provider::{ProviderError, RefusedReason, StreamEvent, UsageSeen};
use crate::record::{ErrorClass, Money, RequestOutcome, RequestStatus, Spending};
use fake::{cancelled_after, failing};

fn money(text: &str) -> Money {
    text.parse().unwrap()
}

fn outcomes(h: &Harness) -> Vec<RequestOutcome> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::RequestOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn a_completed_request_is_charged_its_reported_usage() {
    let mut h = harness(vec![reply("Done.")]);
    let finished = h.say("Go.");
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.status, RequestStatus::Completed);
    // 1000 × 3 + 20 × 15 millionths.
    assert_eq!(outcome.cost_usd, Some(money("0.0033")));
    assert_eq!(
        finished.cost_usd,
        Spending {
            usd: money("0.0033"),
            unpriced: false,
        }
    );
    assert_eq!(finished.usage, outcome.usage);
}

#[test]
fn a_model_without_a_price_records_its_usage_and_a_price_unknown() {
    let options = Options {
        unpriced: true,
        ..PLAIN
    };
    let mut h = harness_with(vec![reply("Done.")], &options);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(finished.usage.input, fake::INPUT);
    let unknown = Spending {
        usd: Money::ZERO,
        unpriced: true,
    };
    assert_eq!(finished.cost_usd, unknown);
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.cost_usd, None);
    let meter: Vec<Spending> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event.kind {
            EventKind::Meter(spent) => Some(spent),
            _ => None,
        })
        .collect();
    assert_eq!(meter, [unknown]);
}

#[test]
fn a_cancelled_request_keeps_what_arrived_and_the_usage_known_so_far() {
    let mut h = harness(vec![cancelled_after("Half an ans")]);
    let finished = h.say("Go.");
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.status, RequestStatus::Cancelled);
    assert_eq!(outcome.error, None);
    // Nothing reported usage before the cancel.
    assert_eq!(outcome.cost_usd, Some(Money::ZERO));
    assert_eq!(finished.cost_usd, Spending::default());
    let output = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let output = output.unwrap();
    assert!(output.partial);
    assert_eq!(
        h.conversation().messages.len(),
        2,
        "the partial answer is kept"
    );
}

#[test]
fn a_failed_request_ends_the_turn_by_its_class() {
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
    assert_eq!(outcome.cost_usd, Some(Money::ZERO));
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
    assert_eq!(outcome.cost_usd, Some(money("0.0033")));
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
    assert_eq!(finished.cost_usd, Spending::default());
    assert!(
        h.bodies()
            .iter()
            .all(|body| !matches!(body, RecordBody::RequestStarted(_)))
    );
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
