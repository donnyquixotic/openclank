//! A request that fails before anything of it is accepted is retried as
//! the retry policy allows, each attempt recorded under one op.

use std::time::Duration;

use super::*;
use crate::frontend::Retry;
use crate::provider::{ProviderError, UsageSeen};
use crate::record::{ErrorClass, RequestOutcome, RequestStarted, RequestStatus};
use fake::failing;

fn status(code: u16, retry_after: Option<Duration>) -> ProviderError {
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    }
}

fn attempts(h: &Harness) -> Vec<(RequestStarted, Option<RequestOutcome>)> {
    let bodies = h.bodies();
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::RequestStarted(started) => Some(started.clone()),
            _ => None,
        })
        .map(|started| {
            let outcome = bodies.iter().find_map(|body| match body {
                RecordBody::RequestOutcome(outcome)
                    if outcome.op == started.op && outcome.attempt == started.attempt =>
                {
                    Some(outcome.clone())
                }
                _ => None,
            });
            (started, outcome)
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
    assert_eq!(
        second_outcome.as_ref().unwrap().status,
        RequestStatus::Completed
    );
    assert_eq!(waited(&h), [Duration::from_secs(1)]);
    let events = h.events.lock().unwrap();
    let retrying = events
        .iter()
        .position(|event| {
            event.kind
                == EventKind::Retrying(Retry {
                    delay: Duration::from_secs(1),
                    attempt: 2,
                    cause: status(503, None),
                })
        })
        .expect("the wait is announced");
    let second_start = events
        .iter()
        .rposition(|event| matches!(&event.kind, EventKind::Record(appended) if matches!(appended.record.body, RecordBody::RequestStarted(_))))
        .unwrap();
    assert!(retrying < second_start, "before the retry starts");
    drop(events);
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
        .map(|(started, _)| started.attempt)
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(waited(&h), [Duration::from_secs(1), Duration::from_secs(2)]);
    let events = h.events.lock().unwrap();
    let announced: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Retrying(retry) => Some((retry.attempt, retry.cause.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(announced, [(2, status(500, None)), (3, status(502, None))]);
}

#[test]
fn only_failures_the_policy_allows_are_retried() {
    let refused = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    let mut h = harness(vec![failing(refused), reply("Connected.")]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    let made = attempts(&h);
    assert_eq!(made.len(), 2);
    assert_eq!(
        made[0].1.as_ref().unwrap().error.as_ref().unwrap().class,
        ErrorClass::Retryable
    );

    for error in [
        status(400, None),
        // A wait longer than the policy honours makes the failure final.
        status(429, Some(Duration::from_secs(40))),
        status(503, Some(Duration::MAX)),
        ProviderError::Unsupported {
            capability: "images".to_owned(),
        },
    ] {
        let mut h = harness(vec![failing(error)]);
        assert_eq!(h.say("Go.").reason, TurnEnd::Error);
        assert_eq!(attempts(&h).len(), 1);
        assert_eq!(waited(&h), []);
    }
    let mut h = harness(vec![
        failing(status(429, Some(Duration::from_secs(7)))),
        failing(status(429, Some(Duration::from_millis(1500)))),
        reply("Ok."),
    ]);
    assert_eq!(h.say("Go.").reason, TurnEnd::Completed);
    assert_eq!(
        waited(&h),
        [Duration::from_secs(7), Duration::from_millis(1500)]
    );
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
fn a_cancel_during_the_backoff_ends_the_turn_without_another_attempt() {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![failing(status(503, None))]));
    let waits = Arc::new(Waits {
        forever: true,
        ..Waits::default()
    });
    let (sender, commands) = tokio::sync::mpsc::channel(8);
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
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
    let setup = setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits));
    let session = Session::start(writer(&store), setup, sink).unwrap();
    let last = block_on(session.run(commands, Ending::Interactive, CancellationToken::new()));
    assert_eq!(last.unwrap(), Some(TurnEnd::Cancelled));
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(waits.asked.lock().unwrap().len(), 1);
}

#[test]
fn refused_provider_state_is_never_retried_even_with_nothing_else_accepted() {
    let opaque = ContentBlock::Opaque {
        protocol: crate::provider::Protocol::OpenAiCompatible,
        payload: json!({ "state": KNOWN }),
        endpoint: None,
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

/// The class of each attempt a turn made against `script`.
fn classes(script: Vec<Vec<Scripted>>) -> Vec<ErrorClass> {
    let mut h = harness(script);
    assert_eq!(h.say("Go.").reason, TurnEnd::Error);
    attempts(&h)
        .into_iter()
        .map(|(_, outcome)| outcome.unwrap().error.unwrap().class)
        .collect()
}

#[test]
fn a_failed_request_is_classed_by_its_status_at_its_last_attempt() {
    use ErrorClass::{Final, Limited, Refused, Retryable};
    let thrice = |error: ProviderError| (0..3).map(|_| failing(error.clone())).collect();
    for code in [401, 402, 403, 404] {
        assert_eq!(
            classes(vec![failing(status(code, None))]),
            [Refused],
            "{code}"
        );
    }
    for code in [400, 413, 422, 501] {
        assert_eq!(
            classes(vec![failing(status(code, None))]),
            [Final],
            "{code}"
        );
    }
    for code in [408, 429, 500, 502, 503, 504, 529] {
        let classes = classes(thrice(status(code, None)));
        assert_eq!(classes, [Retryable, Retryable, Limited], "{code}");
    }
    let too_long = status(429, Some(Duration::from_secs(40)));
    assert_eq!(classes(vec![failing(too_long)]), [Limited]);

    let unreachable = ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    };
    let dropped = ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    };
    for error in [unreachable, dropped] {
        assert_eq!(classes(thrice(error)), [Retryable; 3]);
    }
    let broken = ProviderError::InvalidDelivery {
        reason: crate::provider::InvalidReason::EofBeforeDone,
        usage: UsageSeen::default(),
    };
    assert_eq!(classes(vec![failing(broken)]), [Final]);
    let mut cut = fake::cancelled_after("Partial");
    cut.pop();
    cut.push(Scripted::Yield(Err(status(503, None))));
    assert_eq!(classes(vec![cut]), [Final]);
}
