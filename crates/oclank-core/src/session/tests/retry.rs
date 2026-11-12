//! A request that fails before anything of it is accepted is retried as
//! the retry policy allows, each attempt reserved and recorded under one op.

use std::time::Duration;

use super::*;
use crate::provider::{ProviderError, RefusedReason, UsageSeen};
use crate::record::{Accounting, ErrorClass, RequestOutcome, RequestReserved, RequestStatus};
use fake::failing;

fn status(code: u16, retry_after: Option<Duration>) -> ProviderError {
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    }
}

fn attempts(h: &Harness) -> Vec<(RequestReserved, Option<RequestOutcome>)> {
    let bodies = h.bodies();
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::RequestReserved(reserved) => Some(reserved.clone()),
            _ => None,
        })
        .map(|reserved| {
            let outcome = bodies.iter().find_map(|body| match body {
                RecordBody::RequestOutcome(outcome)
                    if outcome.op == reserved.op && outcome.attempt == reserved.attempt =>
                {
                    Some(outcome.clone())
                }
                _ => None,
            });
            (reserved, outcome)
        })
        .collect()
}

fn waited(h: &Harness) -> Vec<Duration> {
    h.waits.asked.lock().unwrap().clone()
}

#[test]
fn a_transmitted_failure_is_retried_under_the_same_op_and_succeeds() {
    let mut h = harness(vec![failing(status(503, None)), reply("Second time.")]);
    let finished = h.say("Go.");
    assert_eq!((finished.reason, finished.steps), (TurnEnd::Completed, 1));
    let attempts = attempts(&h);
    assert_eq!(attempts.len(), 2);
    let (first, first_outcome) = &attempts[0];
    let (second, second_outcome) = &attempts[1];
    assert_eq!((first.op, first.attempt), (second.op, 1));
    assert_eq!(second.attempt, 2);
    let first_outcome = first_outcome.as_ref().unwrap();
    assert_eq!(first_outcome.status, RequestStatus::Error);
    assert_eq!(
        first_outcome.error.as_ref().unwrap().class,
        ErrorClass::Retryable
    );
    assert_eq!(first_outcome.accounting, Accounting::Uncertain);
    assert_eq!(
        second_outcome.as_ref().unwrap().status,
        RequestStatus::Completed
    );
    // The first attempt's uncertain spending counts against what is left.
    assert_eq!(finished.cost_usd.uncertain, first.reservation_usd);
    assert_eq!(waited(&h), [Duration::from_secs(1)]);
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(h.provider.requests()[1].tags.attempt, 2);
    let output = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let output = output.unwrap();
    assert_eq!((output.op, output.attempt), (first.op, 2));
}

#[test]
fn attempts_stop_at_three_with_backoff_doubling() {
    let mut h = harness(vec![
        failing(status(500, None)),
        failing(status(502, None)),
        failing(status(503, None)),
    ]);
    let finished = h.say("Go.");
    assert_eq!((finished.reason, finished.steps), (TurnEnd::Error, 1));
    let numbers: Vec<u32> = attempts(&h)
        .iter()
        .map(|(reserved, _)| reserved.attempt)
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(waited(&h), [Duration::from_secs(1), Duration::from_secs(2)]);
}

#[test]
fn only_failures_the_policy_allows_are_retried() {
    let refused = ProviderError::Refused {
        reason: RefusedReason::ConnectionRefused,
    };
    let mut h = harness(vec![failing(refused), reply("Connected.")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    let made = attempts(&h);
    assert_eq!(made.len(), 2);
    assert_eq!(made[0].1.as_ref().unwrap().accounting, Accounting::Released);

    for error in [
        status(400, None),
        // A wait longer than the policy honours makes the failure final.
        status(429, Some(Duration::from_secs(40))),
        ProviderError::Refused {
            reason: RefusedReason::CredentialInRequest,
        },
    ] {
        let mut h = harness(vec![failing(error)]);
        assert_eq!(h.say("Go.").reason, TurnEnd::Error);
        assert_eq!(attempts(&h).len(), 1);
        assert_eq!(waited(&h), []);
    }
    let mut h = harness(vec![
        failing(status(429, Some(Duration::from_secs(7)))),
        reply("Ok."),
    ]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(waited(&h), [Duration::from_secs(7)]);
}

#[test]
fn a_failure_after_accepted_content_is_never_retried() {
    let mut script = fake::cancelled_after("Partial");
    script.pop();
    script.push(Scripted::Yield(Err(ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    })));
    let mut h = harness(vec![script, reply("unreachable")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(attempts(&h).len(), 1);
    assert_eq!(h.provider.requests().len(), 1);
}

#[test]
fn the_budget_is_checked_again_before_every_attempt() {
    // One reservation fits; after it is kept as uncertain, a second does not.
    let options = Options {
        budget: Some("0.1"),
        ..PLAIN
    };
    let mut h = harness_with(
        vec![failing(status(503, None)), reply("unreachable")],
        &options,
    );
    let finished = h.say("Go.");
    assert_eq!((finished.reason, finished.steps), (TurnEnd::Budget, 1));
    assert_eq!(attempts(&h).len(), 1);
}

#[test]
fn a_cancel_during_the_backoff_ends_the_turn_without_another_attempt() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![failing(status(503, None))]));
    let waits = Arc::new(Waits {
        forever: true,
        ..Waits::default()
    });
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "Go.".to_owned(),
            attachments: Vec::new(),
            images: Vec::new(),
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
    let setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    let session = Session::start(writer(&fs), setup, sink).unwrap();
    let last = block_on(session.run(commands, Ending::Interactive, CancellationToken::new()));
    assert_eq!(
        last.unwrap(),
        RunCompletion::Completed(Some(TurnEnd::Cancelled))
    );
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(waits.asked.lock().unwrap().len(), 1);
}

#[test]
fn refused_provider_state_is_never_retried_even_with_nothing_else_accepted() {
    let opaque = ContentBlock::Opaque {
        protocol: crate::provider::Protocol::OpenAiCompatible,
        payload: json!({ "state": KNOWN }),
    };
    let script = vec![
        Scripted::Yield(Ok(crate::provider::StreamEvent::Started {
            response_id: None,
        })),
        Scripted::Yield(Ok(crate::provider::StreamEvent::Opaque(opaque))),
        Scripted::Yield(Err(ProviderError::Transport {
            reason: "reset".to_owned(),
            usage: UsageSeen::default(),
        })),
    ];
    let mut h = harness(vec![script, reply("unreachable")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    assert_eq!(attempts(&h).len(), 1);
    assert_eq!(h.provider.requests().len(), 1);
}
