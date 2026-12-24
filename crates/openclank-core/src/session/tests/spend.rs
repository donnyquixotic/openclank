//! What a turn spends, and how a request that fails or is cancelled ends it.

use super::*;
use crate::frontend::ContextUse;
use crate::provider::{ProviderError, StreamEvent, UsageSeen};
use crate::record::{ErrorClass, Money, RequestOutcome, RequestStatus, Spending, ToolStatus};
use fake::{calls_cut_by, cancelled_after, failing};
use full::file_tools_over;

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
    let options = Options { unpriced: true };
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

/// Checks that the calls of a response cut by `end` are recorded as
/// `expected`, and that the model's next request carries the same results.
fn assert_calls_cut_by(end: Scripted, expected: [(ToolStatus, &str); 2]) {
    let root = Scratch::new();
    let mut h = harness(vec![calls_cut_by(end), reply("Done.")]);
    h.session.files = Some(file_tools_over(&root));
    h.say("Go.");
    h.say("Go on.");
    let bodies = h.bodies();
    let recorded: Vec<_> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some((outcome.status, outcome.result.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(recorded, expected);
    let next = &h.provider.requests()[1];
    let sent: Vec<_> = next
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id, text, ..
            } => Some((tool_use_id.as_str(), text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [("whole", expected[0].1), ("cut", expected[1].1)]);
}

#[test]
fn calls_your_cancel_stopped_before_they_ran_are_cancelled() {
    let cancelled = (ToolStatus::Cancelled, "The call was cancelled.");
    assert_calls_cut_by(Scripted::Cancel, [cancelled; 2]);
}

#[test]
fn calls_a_broken_stream_stopped_are_not_executed() {
    let broken = ProviderError::Transport {
        reason: "connection reset".to_owned(),
        usage: UsageSeen::default(),
    };
    assert_calls_cut_by(
        Scripted::Yield(Err(broken)),
        [
            (
                ToolStatus::NotExecuted,
                "The turn ended before this call could run.",
            ),
            (
                ToolStatus::NotExecuted,
                "arguments were incomplete when the stream ended",
            ),
        ],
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
    let classes: Vec<_> = attempts
        .into_iter()
        .inspect(|outcome| assert_eq!(outcome.status, RequestStatus::Error))
        .map(|outcome| outcome.error.unwrap().class)
        .collect();
    assert_eq!(
        classes,
        [
            ErrorClass::Retryable,
            ErrorClass::Retryable,
            ErrorClass::Limited
        ]
    );
    assert!(
        !h.bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::ModelOutput(_)))
    );

    let unsent = ProviderError::Unsupported {
        capability: "images".to_owned(),
    };
    let mut h = harness(vec![failing(unsent)]);
    h.say("Go.");
    let [outcome] = outcomes(&h).try_into().unwrap();
    assert_eq!(outcome.error.unwrap().class, ErrorClass::Unsupported);
    assert_eq!(outcome.cost_usd, Some(Money::ZERO));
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

#[test]
fn after_each_request_the_front_end_hears_how_full_the_window_is() {
    let mut h = harness(vec![reply("Done.")]);
    h.say("Go.");
    let context: Vec<ContextUse> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event.kind {
            EventKind::Context(context) => Some(context),
            _ => None,
        })
        .collect();
    let [used] = context[..] else {
        panic!("{context:?}");
    };
    let tokens = h.conversation().context;
    assert!(tokens > fake::INPUT, "the output counts too: {tokens}");
    assert_eq!(
        used,
        ContextUse {
            tokens,
            window: 128_000
        }
    );
}
