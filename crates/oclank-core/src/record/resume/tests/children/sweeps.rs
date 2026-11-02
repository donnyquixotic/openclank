//! Crashes while resume recovers a child: at every step, and at every step
//! of a retry after a step failed. The oracle is state equivalence,
//! exactly-once settlement in both sessions, and a delegate outcome that
//! never precedes the child's copy of its closure.

use super::super::sweeps::settlements;
use super::*;

/// A delegate cut with its child mid-turn and holding an `always` answer,
/// and, when `closed`, the root's closure of that answer without its copy.
fn cut(closed: bool) -> (SimFs, Seq) {
    let (mut root, op) = delegating();
    let mut child = root.child(op);
    child_turn(&mut child, "half done", &[]);
    let answer = always_in_child(&mut child);
    if closed {
        root.append(closure(answer, None, vec![rule()]));
    }
    (crash_both(root, child), op)
}

/// What resume must leave the same however often it was cut.
#[derive(Debug, PartialEq)]
struct State {
    delegate: ToolState,
    envelope: Option<Envelope>,
    ledger: Ledger,
    child_tools: BTreeMap<String, ToolState>,
    child_open_attempts: usize,
    child_open_turn: Option<u32>,
    copies: usize,
}

fn state(fs: &SimFs, op: Seq) -> State {
    let root = Replay::fold(&records_of(fs), &Payloads::new(fs, &layout())).unwrap();
    let records = child_records_of(fs);
    let child = Replay::fold(&records, &Payloads::new(fs, &child_layout())).unwrap();
    let delegate = &root.operations.tools[&op];
    State {
        delegate: delegate.state(),
        envelope: delegate.outcome.as_ref().and_then(|o| o.envelope.clone()),
        ledger: root.ledger,
        child_tools: child
            .operations
            .tools
            .values()
            .map(|tool| (tool.call.call_id.clone(), tool.state()))
            .collect(),
        child_open_attempts: child
            .operations
            .requests
            .values()
            .flat_map(BTreeMap::values)
            .filter(|attempt| attempt.outcome.is_none())
            .count(),
        child_open_turn: child.open_turn,
        copies: child_copies(&records).len(),
    }
}

fn assert_once(fs: &SimFs) {
    for records in [records_of(fs), child_records_of(fs)] {
        let counts = settlements(&records);
        let twice: Vec<_> = counts.iter().filter(|(_, n)| **n > 1).collect();
        assert!(twice.is_empty(), "settled more than once: {twice:?}");
    }
}

/// Whatever a cut left durable, a delegate outcome has the child's copy.
fn assert_outcome_follows_copy(fs: &SimFs, op: Seq) {
    if !delegate_outcomes(fs, op).is_empty() {
        assert_eq!(child_copies(&child_records_of(fs)).len(), 1);
    }
}

fn resume_to(fs: &SimFs, op: Seq, expected: &State) {
    let resumed = try_resume(fs).unwrap();
    let expected_grants = usize::from(expected.copies == 0);
    assert_eq!(
        resumed.grants.len(),
        expected_grants,
        "the answer handed on"
    );
    drop(resumed);
    assert_eq!(&state(fs, op), expected);
    assert_once(fs);
}

fn reference(closed: bool) -> State {
    let (fs, op) = cut(closed);
    drop(try_resume(&fs).unwrap());
    let expected = state(&fs, op);
    let settled = if closed {
        ToolState::Settled
    } else {
        ToolState::Uncertain
    };
    assert_eq!(expected.delegate, settled);
    assert_eq!(expected.copies, usize::from(closed));
    assert_eq!(
        (expected.child_open_attempts, expected.child_open_turn),
        (0, None)
    );
    expected
}

fn sweep_crashes(closed: bool) {
    let expected = reference(closed);
    for at in 0.. {
        let (fs, op) = cut(closed);
        fs.plan(at, Fault::Stop);
        drop(try_resume(&fs));
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            let crashed = fs.crash(keep);
            assert_outcome_follows_copy(&crashed, op);
            resume_to(&crashed, op, &expected);
        }
        if !stopped {
            assert!(at > 0, "resume ran no effects");
            return;
        }
    }
}

fn sweep_failures(closed: bool) {
    let expected = reference(closed);
    for fail_at in 0.. {
        let (fs, _) = cut(closed);
        fs.plan(fail_at, Fault::Fail);
        drop(try_resume(&fs));
        if fs.steps() <= fail_at {
            assert!(fail_at > 0, "resume ran no effects");
            return;
        }
        for stop_at in 0.. {
            let (fs, op) = cut(closed);
            fs.plan(fail_at, Fault::Fail);
            drop(try_resume(&fs));
            fs.plan(stop_at, Fault::Stop);
            drop(try_resume(&fs));
            let crashed = fs.crash(0);
            assert_outcome_follows_copy(&crashed, op);
            resume_to(&crashed, op, &expected);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}

#[test]
fn a_crash_at_any_step_of_recovering_a_child_with_a_closure_to_copy_resumes_to_the_same_state() {
    sweep_crashes(true);
}

#[test]
fn a_crash_at_any_step_of_recovering_a_child_with_a_pending_answer_resumes_to_the_same_state() {
    sweep_crashes(false);
}

#[test]
fn a_failed_step_then_a_crash_in_the_retry_of_recovering_a_child_resumes_to_the_same_state() {
    sweep_failures(true);
}
