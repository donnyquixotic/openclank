//! `exec`'s spending limit: nothing is sent once a run's spending reaches
//! it, the run says how to go on, and a run that finished at it exits well.

use tokio::sync::mpsc;

use super::compact::{compacted, errors};
use super::*;
use crate::frontend::{Command, Submission};
use crate::record::{EngineError, TurnEnd};
use crate::session::inbox::Inbound;

/// What a run stopped at `usd` says.
fn stopped_at(usd: &str) -> String {
    format!(
        "stopped at the ${usd} limit; to go on: openclank exec --continue --max-budget-usd {usd} \"<what to do next>\""
    )
}

/// A harness answering with `responses`, its run's spending limited to
/// `usd`. Each reply costs $0.0033, and each reply that calls a tool
/// $0.00345.
fn limited(responses: Vec<Vec<Scripted>>, usd: &str) -> Harness {
    let Harness {
        store,
        provider,
        events,
        waits,
        session,
    } = harness(responses);
    let session = session.with_spend_limit(usd.parse().ok());
    Harness {
        store,
        provider,
        events,
        waits,
        session,
    }
}

/// Runs `h` on `prompt` as `exec` does: how its last turn ended, what it
/// recorded and what it sent.
fn exec(h: Harness, prompt: &str) -> (Option<TurnEnd>, Vec<RecordBody>, usize) {
    let (sender, commands) = mpsc::channel(1);
    let submitted = Submission {
        text: prompt.to_owned(),
        source: InputSource::ExecArg,
    };
    sender.try_send(Command::Submit(submitted)).unwrap();
    drop(sender);
    let last = block_on(
        h.session
            .run(commands, Ending::Exec, CancellationToken::new()),
    )
    .unwrap();
    (
        last,
        files::bodies_of(&h.store),
        h.provider.requests().len(),
    )
}

/// The messages of the `budget` errors in `bodies`.
fn budget(bodies: &[RecordBody]) -> Vec<String> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Error(EngineError { class, message }) if class == "budget" => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn past_the_limit_the_step_after_a_call_is_not_sent() {
    let h = limited(
        vec![calls(&[("c1", "nothing", "{}")]), reply("Past the limit.")],
        "0.003",
    );
    let (last, bodies, sent) = exec(h, "Go.");
    assert_eq!((last, sent), (Some(TurnEnd::Error), 1));
    assert_eq!(budget(&bodies), [stopped_at("0.003")]);
}

#[test]
fn a_run_whose_last_reply_reached_the_limit_finished_its_work() {
    let (last, bodies, sent) = exec(limited(vec![reply("Done.")], "0.003"), "Go.");
    assert_eq!((last, sent), (Some(TurnEnd::Completed), 1));
    assert_eq!(budget(&bodies), Vec::<String>::new());
}

#[test]
fn a_continued_run_counts_its_spending_from_zero() {
    let mut h = harness(vec![reply("One."), reply("Two.")]);
    h.say("a");
    h.say("b");
    // $0.0066 spent before this run, more than its limit.
    let Harness { store, session, .. } = h;
    let id = session.writer.session();
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(vec![reply("Three.")]));
    let session = Session::resume(
        opened,
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap()
    .with_spend_limit("0.005".parse().ok());
    let h = Harness {
        store,
        provider,
        events: Arc::default(),
        waits: Arc::default(),
        session,
    };
    let (last, _, sent) = exec(h, "c");
    assert_eq!((last, sent), (Some(TurnEnd::Completed), 1));
}

#[test]
fn a_compaction_is_held_to_the_limit_and_one_that_spends_its_last_stops_the_next_turn() {
    let compact = |h: &mut Harness| {
        for input in ["a", "b", "c"] {
            h.say(input);
        }
        let asked = Inbound::Command(Command::Compact(String::new()));
        h.session.handle(asked, None).unwrap();
        block_on(h.session.compact_if_asked(&CancellationToken::new())).unwrap();
    };
    // Three turns spend $0.0099, past $0.009: no summary is asked for.
    let mut h = limited(vec![reply("One."), reply("Two."), reply("Three.")], "0.009");
    compact(&mut h);
    assert_eq!(h.provider.requests().len(), 3);
    assert_eq!(
        errors(&h),
        ["Nothing was compacted: the spending limit was reached."]
    );
    // The summary takes it to $0.0132, past $0.012: the next turn sends
    // nothing.
    let mut h = limited(
        vec![
            reply("One."),
            reply("Two."),
            reply("Three."),
            reply("The summary."),
            reply("Past the limit."),
        ],
        "0.012",
    );
    compact(&mut h);
    assert_eq!(compacted(&h).len(), 1);
    assert_eq!(h.say("d").reason, TurnEnd::Error);
    assert_eq!(h.provider.requests().len(), 4);
}
