//! The `always` rules a crash left without their closure.

use super::*;

fn rule() -> Rule {
    Rule(serde_json::from_value(json!({"executable": "/usr/bin/cargo"})).unwrap())
}

/// A call answered `always` that never started, cut before its closure.
pub(super) fn always_answered(rule: Option<Rule>) -> (SimFs, Seq, Seq) {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    builder.settle_request(request, 1, "0.01");
    let output = builder.tool_uses(request, &["call_1"]);
    let op = builder.call(output, 0, "call_1", "shell");
    builder.decide(op, Decision::Ask, None);
    builder.prompt(op);
    let answer = builder.answer_with(op, Answer::Always, rule);
    (builder.crash(), op, answer)
}

fn resume_granting(fs: &SimFs, rules: &Rules) -> ResumedSession {
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    resume(
        &effects,
        &Arc::new(Redactor::new()),
        &layout(),
        &Found,
        rules,
    )
    .unwrap()
}

fn outcome_of(fs: &SimFs, op: Seq) -> ToolOutcome {
    records_of(fs)
        .into_iter()
        .find_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == op => Some(outcome),
            _ => None,
        })
        .expect("the call has its outcome")
}

fn closure(answer: Seq, declined: Option<GrantDecline>) -> GrantClosure {
    GrantClosure {
        answer: SessionSeq {
            session: session_id(),
            seq: answer,
        },
        declined,
    }
}

#[test]
fn a_rule_without_its_closure_is_stored_and_its_closure_handed_on() {
    let (fs, op, answer) = always_answered(Some(rule()));
    let rules = Rules::default();
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(resumed.grants, [closure(answer, None)]);
    assert!(resumed.pending_grants.is_empty());
    drop(resumed);
    assert_eq!(*rules.stored.lock().unwrap(), [rule()]);
    let outcome = outcome_of(&fs, op);
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::NotExecuted, Some(DenyReason::Resumed))
    );
}

#[test]
fn a_resume_cut_before_the_closure_stores_again_and_hands_on_the_same_closure() {
    let (fs, _, answer) = always_answered(Some(rule()));
    let rules = Rules::default();
    drop(resume_granting(&fs, &rules));
    let again = resume_granting(&fs, &rules);
    assert_eq!(again.grants, [closure(answer, None)]);
    drop(again);
    assert_eq!(*rules.calls.lock().unwrap(), 2, "storing is idempotent");
    assert_eq!(*rules.stored.lock().unwrap(), [rule()]);
}

#[test]
fn an_answer_its_root_policy_closes_is_left_alone() {
    let (fs, _, answer) = always_answered(Some(rule()));
    let mut writer = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout())
        .unwrap()
        .writer;
    writer
        .append(RecordBody::Policy(Policy {
            mode: PermissionMode::Ask,
            lowered_from: None,
            rules: vec![rule()],
            deny_rules: Vec::new(),
            protected_paths: Vec::new(),
            secret_exclusions: None,
            sandbox: sandbox(true),
            no_sandbox_flag: false,
            source: ConfigSource::AlwaysAnswer,
            from_answer: Some(SessionSeq {
                session: session_id(),
                seq: answer,
            }),
            declined: None,
        }))
        .unwrap();
    drop(writer);
    let rules = Rules::default();
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(resumed.grants, []);
    assert_eq!(*rules.calls.lock().unwrap(), 0);
}

#[test]
fn a_declined_rule_is_closed_as_declined_and_its_call_says_why() {
    let (fs, op, answer) = always_answered(Some(rule()));
    let rules = Rules {
        decline: Some(GrantDecline::Credential),
        ..Rules::default()
    };
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(
        resumed.grants,
        [closure(answer, Some(GrantDecline::Credential))]
    );
    drop(resumed);
    assert!(
        rules.stored.lock().unwrap().is_empty(),
        "the file is unchanged"
    );
    let outcome = outcome_of(&fs, op);
    assert_eq!(outcome.status, ToolStatus::NotExecuted);
    assert_eq!(
        outcome.result,
        Spill::Inline(
            "Not run after a crash; its always rule was not saved, because it now carries a \
             credential."
                .to_owned()
        )
    );
}

#[test]
fn an_answer_recorded_without_its_rule_is_declined_as_invalid() {
    let (fs, _, answer) = always_answered(None);
    let rules = Rules::default();
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(
        resumed.grants,
        [closure(answer, Some(GrantDecline::Invalid))]
    );
    drop(resumed);
    assert_eq!(*rules.calls.lock().unwrap(), 0, "nothing to store");
}

#[test]
fn a_rule_that_cannot_be_shown_durable_stays_pending_and_closes_nothing() {
    let (fs, op, answer) = always_answered(Some(rule()));
    let rules = Rules {
        fail: true,
        ..Rules::default()
    };
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(resumed.grants, []);
    let pending: Vec<Seq> = resumed
        .pending_grants
        .iter()
        .map(|p| p.answer.seq)
        .collect();
    assert_eq!(pending, [answer]);
    drop(resumed);
    let outcome = outcome_of(&fs, op);
    assert_eq!(
        outcome.result,
        Spill::Inline(String::new()),
        "the call is settled as any other never started"
    );
    let retried = resume_granting(&fs, &Rules::default());
    assert_eq!(
        retried.grants,
        [closure(answer, None)],
        "a later resume stores it"
    );
}

#[test]
fn a_call_that_ran_keeps_its_outcome_when_its_rule_is_declined() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    builder.settle_request(request, 1, "0.01");
    let output = builder.tool_uses(request, &["call_1"]);
    let op = builder.call(output, 0, "call_1", "shell");
    builder.prompt(op);
    let answer = builder.answer_with(op, Answer::Always, Some(rule()));
    builder.intent(op, "shell", sandboxed(false));
    builder.outcome(op, None);
    let fs = builder.crash();
    let before = outcome_of(&fs, op);
    let rules = Rules {
        decline: Some(GrantDecline::NoRoom),
        ..Rules::default()
    };
    let resumed = resume_granting(&fs, &rules);
    assert_eq!(
        resumed.grants,
        [closure(answer, Some(GrantDecline::NoRoom))]
    );
    drop(resumed);
    assert_eq!(
        outcome_of(&fs, op),
        before,
        "a completed call is never changed"
    );
    let outcomes = records_of(&fs)
        .iter()
        .filter(|r| matches!(&r.body, RecordBody::ToolOutcome(o) if o.op == op))
        .count();
    assert_eq!(outcomes, 1);
}

#[test]
fn a_crash_at_any_step_of_resume_still_hands_on_the_closure() {
    for at in 0.. {
        let (fs, _, answer) = always_answered(Some(rule()));
        let rules = Rules::default();
        fs.plan(at, Fault::Stop);
        let effects: Arc<dyn Effects> = Arc::new(fs.clone());
        let outcome = resume(
            &effects,
            &Arc::new(Redactor::new()),
            &layout(),
            &Found,
            &rules,
        );
        let stopped = fs.is_stopped();
        drop(outcome);
        let crashed = fs.crash(0);
        let resumed = resume_granting(&crashed, &rules);
        assert_eq!(resumed.grants, [closure(answer, None)], "crash at {at}");
        drop(resumed);
        assert_eq!(*rules.stored.lock().unwrap(), [rule()]);
        if !stopped {
            return;
        }
    }
}
