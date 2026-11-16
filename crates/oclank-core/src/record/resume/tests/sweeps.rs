//! Crashes during resume: at every step, and at every step of a retry after
//! a step failed. The oracle is state equivalence and exactly-once
//! settlement, never record-for-record equality.

use std::collections::BTreeMap;

use super::*;

/// A session cut in the middle of a turn, with an operation open in nearly
/// every row of the transition table.
pub(super) fn cut_session() -> SimFs {
    let mut b = Builder::new(PermissionMode::FullAuto);
    b.turn(1);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let output = b.tool_uses(request, &ids);
    let tools = ["shell", "shell", "shell", "shell", "shell", "shell", "edit"];
    let calls: Vec<Seq> = ids
        .iter()
        .zip(tools)
        .zip(0..)
        .map(|((id, tool), index)| b.call(output, index, id, tool))
        .collect();
    b.decide(calls[1], Decision::Deny, Some(PolicyDenial::Rule));
    b.decide(calls[2], Decision::Ask, None);
    b.prompt(calls[2]);
    b.prompt(calls[3]);
    b.answer(calls[3], Answer::No);
    b.intent(calls[4], "shell", sandboxed(false));
    b.process(calls[4]);
    b.intent(calls[5], "shell", unsandboxed());
    b.edit(calls[6], "src/lib.rs");
    b.compaction();
    b.reserve(Purpose::Compaction, "0.2");
    b.input("later", InputState::Queued);
    b.crash()
}

/// What resume must leave the same however often it was cut.
#[derive(Debug, PartialEq)]
struct Summary {
    conversation: Vec<crate::provider::Message>,
    /// By call id, since a call resume writes takes whatever seq is next.
    tools: BTreeMap<String, ToolState>,
    /// What each settled outcome says changed, by call id.
    touched: BTreeMap<String, Option<Vec<Touched>>>,
    ledger: Ledger,
    queued_inputs: Vec<Seq>,
    open_turn: Option<u32>,
    open_compactions: usize,
    open_attempts: usize,
    mode: Option<PermissionMode>,
}

fn summary(replay: &Replay) -> Summary {
    let operations = &replay.operations;
    Summary {
        conversation: replay.conversation.clone(),
        tools: operations
            .tools
            .values()
            .map(|tool| (tool.call.call_id.clone(), tool.state()))
            .collect(),
        touched: operations
            .tools
            .values()
            .filter_map(|tool| {
                let outcome = tool.outcome.as_ref()?;
                Some((tool.call.call_id.clone(), outcome.touched.clone()))
            })
            .collect(),
        ledger: replay.ledger,
        queued_inputs: replay.queued_inputs.clone(),
        open_turn: replay.open_turn,
        open_compactions: operations.compactions.values().filter(|c| !c.ended).count(),
        open_attempts: operations
            .requests
            .values()
            .flat_map(BTreeMap::values)
            .filter(|attempt| attempt.outcome.is_none())
            .count(),
        mode: replay.policy.as_ref().map(|(_, policy)| policy.mode),
    }
}

/// How many times each settlement was written, keyed by what it settles.
pub(super) fn settlements(records: &[Record]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for record in records {
        let key = match &record.body {
            RecordBody::ToolOutcome(o) => format!("tool {}", o.op.0),
            RecordBody::ApprovalAnswered(a) => format!("answer {}", a.op.0),
            RecordBody::RequestOutcome(o) => format!("request {} {}", o.op.0, o.attempt),
            RecordBody::CompactionFailed(f) => format!("compaction {}", f.op.0),
            RecordBody::TurnFinished(f) => format!("turn {}", f.turn),
            RecordBody::ToolCall(c) => match c.origin {
                Origin::Model { output, index } => format!("call {} {index}", output.0),
                Origin::User => format!("call {}", c.op.0),
                Origin::Engine(origin) => format!("internal check for {}", origin.parent.0),
            },
            _ => continue,
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// Resumes what a crash left, then checks it against a resume that was
/// never cut, and checks that what resume returns is what the disk holds.
fn assert_equivalent(fs: &SimFs, expected: &Summary, inspector: &dyn Inspector) {
    let resumed = try_resume_with(fs, inspector).unwrap();
    assert_eq!(&summary(&resumed.replay), expected);
    drop(resumed);
    let records = records_of(fs);
    let layout = layout();
    let on_disk = Replay::fold(&records, &Payloads::new(fs, &layout)).unwrap();
    assert_eq!(
        &summary(&on_disk),
        expected,
        "the disk holds what was returned"
    );
    let counts = settlements(&records);
    let twice: Vec<_> = counts.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "settled more than once: {twice:?}");
}

fn reference(inspector: &dyn Inspector) -> Summary {
    let fs = cut_session();
    let resumed = try_resume_with(&fs, inspector).unwrap();
    let reference = summary(&resumed.replay);
    assert_eq!(resumed.reconcile.len(), 1, "only the unconfined command");
    reference
}

/// Stops resume at each of its steps, at both extremes of what survives
/// unsynced, and checks each crash resumes to the reference.
fn sweep_crashes(inspector: &dyn Inspector) {
    let expected = reference(inspector);
    for at in 0.. {
        let fs = cut_session();
        fs.plan(at, Fault::Stop);
        let outcome = try_resume_with(&fs, inspector);
        let stopped = fs.is_stopped();
        drop(outcome);
        for keep in [0, usize::MAX] {
            assert_equivalent(&fs.crash(keep), &expected, inspector);
        }
        if !stopped {
            assert!(at > 0, "resume ran no effects");
            return;
        }
    }
}

#[test]
fn the_reference_resume_settles_every_automatic_row() {
    let expected = reference(&Found);
    let open: Vec<_> = expected
        .tools
        .iter()
        .filter(|(_, state)| **state != ToolState::Settled)
        .collect();
    assert_eq!(
        open,
        [
            (&"e".to_owned(), &ToolState::OwnershipUnknown),
            (&"f".to_owned(), &ToolState::Uncertain),
        ]
    );
    assert_eq!(expected.tools.len(), 8, "the uncalled use has its call");
    assert_eq!(
        expected.touched["g"],
        Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(ContentHash::of(b"before")),
            after: Some(ContentHash::of(b"after")),
            mode_before: Some(Mode::Regular),
            mode_after: Some(Mode::Regular),
        }]),
        "the interrupted edit is recovered with its recorded states"
    );
    assert_eq!(
        (
            expected.open_turn,
            expected.open_compactions,
            expected.open_attempts
        ),
        (None, 0, 0)
    );
    assert_eq!(expected.ledger.uncertain, money("0.2"));
}

#[test]
fn a_crash_at_any_step_of_resume_resumes_to_the_same_state() {
    sweep_crashes(&Found);
}

#[test]
fn a_crash_at_any_step_of_a_resume_that_spills_a_finding_resumes_to_the_same_state() {
    sweep_crashes(&FoundAtLength);
}

#[test]
fn a_failed_step_then_a_crash_at_any_step_of_the_retry_resumes_to_the_same_state() {
    let expected = reference(&Found);
    for fail_at in 0.. {
        let fs = cut_session();
        fs.plan(fail_at, Fault::Fail);
        drop(try_resume(&fs));
        if fs.steps() <= fail_at {
            assert!(fail_at > 0, "resume ran no effects");
            return;
        }
        for stop_at in 0.. {
            let fs = cut_session();
            fs.plan(fail_at, Fault::Fail);
            drop(try_resume(&fs));
            fs.plan(stop_at, Fault::Stop);
            drop(try_resume(&fs));
            assert_equivalent(&fs.crash(0), &expected, &Found);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}
