//! Every row of the transition table, as the records describe it.

use super::*;

fn decided(session: &mut Session, op: Seq, decision: Decision) {
    session.append(RecordBody::PermissionDecided(PermissionDecided {
        op,
        decision,
        rule: Some(None),
        reason: "because".to_owned(),
        deny_reason: Some((decision == Decision::Deny).then_some(PolicyDenial::Rule)),
        policy: Seq(1),
        live_policy: SessionSeq {
            session: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
            seq: Seq(1),
        },
    }));
}

fn prompted(session: &mut Session, op: Seq) {
    session.append(RecordBody::ApprovalRequested(ApprovalRequested {
        op,
        intent_hash: hash(),
        display: "run?".to_owned(),
        for_session: None,
    }));
}

fn answered(session: &mut Session, op: Seq, answer: Answer) {
    session.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
        op,
        intent_hash: hash(),
        answer,
        rule: None,
    }));
}

fn intent(session: &mut Session, op: Seq, tool: &str, sandbox: AppliedSandbox) {
    session.append(RecordBody::ToolIntent(ToolIntent {
        after: None,
        read_execution: None,
        op,
        tool: tool.to_owned(),
        args: Spill::Inline(JsonObject::new()),
        intent_hash: hash(),
        cwd: "/work/proj".to_owned(),
        preimage: Some(None),
        observed_absent: Vec::new(),
        sandbox,
        env_policy: hash(),
        timeout_ms: 10,
        policy: Seq(1),
        child: Some(None),
        child_budget_usd: Some(None),
    }));
}

fn sandboxed(network: bool) -> AppliedSandbox {
    AppliedSandbox {
        applied: SandboxKind::Landlock,
        network,
        signals_scoped: Some(true),
    }
}

/// Landlock below ABI 6, which cannot keep signals inside the command tree.
fn unscoped() -> AppliedSandbox {
    AppliedSandbox {
        signals_scoped: Some(false),
        ..sandboxed(false)
    }
}

fn unsandboxed() -> AppliedSandbox {
    AppliedSandbox {
        applied: SandboxKind::None,
        network: false,
        signals_scoped: Some(false),
    }
}

fn reconciled(session: &mut Session, op: Seq) {
    reconciled_as(session, op, Verdict::Done, "checked");
}

fn reconciled_as(session: &mut Session, op: Seq, verdict: Verdict, note: &str) {
    reconciled_with(session, op, Some(verdict), note);
}

fn reconciled_with(session: &mut Session, op: Seq, verdict: Option<Verdict>, note: &str) {
    session.append(RecordBody::Reconciled(Reconciled {
        op,
        verdict,
        note: note.to_owned(),
        ownership: OwnershipSettled::Resolved,
        stop: None,
    }));
}

fn outcome_with_ownership(session: &mut Session, op: Seq, ownership: Ownership) {
    session.append(RecordBody::ToolOutcome(ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(String::new()),
        capture: None,
        touched: None,
        process: Some(ProcessOutcome {
            pgid: Some(7),
            reaped: false,
            ownership,
        }),
        edit: None,
        envelope: None,
    }));
}

fn shell_call(session: &mut Session) -> Seq {
    session.call("", "user_shell", Origin::User, "make")
}

type Build = fn(&mut Session, Seq);

fn state_after(build: impl FnOnce(&mut Session, Seq)) -> ToolState {
    let mut session = Session::new();
    let op = shell_call(&mut session);
    build(&mut session, op);
    let replay = session.replay();
    replay.operations.tools[&op].state()
}

#[test]
fn each_open_state_of_the_table_is_told_apart() {
    let cases: [(ToolState, Build); 11] = [
        (ToolState::NotEvaluated, |_, _| {}),
        (ToolState::Denied, |s, op| decided(s, op, Decision::Deny)),
        (ToolState::NotPrompted, |s, op| {
            decided(s, op, Decision::Ask);
        }),
        (ToolState::AwaitingApproval, |s, op| {
            decided(s, op, Decision::Ask);
            prompted(s, op);
        }),
        (ToolState::Refused, |s, op| {
            decided(s, op, Decision::Ask);
            prompted(s, op);
            answered(s, op, Answer::No);
        }),
        (ToolState::Expired, |s, op| {
            decided(s, op, Decision::Ask);
            prompted(s, op);
            answered(s, op, Answer::Expired);
        }),
        (ToolState::NotStarted, |s, op| {
            decided(s, op, Decision::Allow);
        }),
        (ToolState::NotStarted, |s, op| {
            decided(s, op, Decision::Ask);
            prompted(s, op);
            answered(s, op, Answer::Always);
        }),
        (ToolState::Uncertain, |s, op| {
            decided(s, op, Decision::Allow);
            intent(s, op, "user_shell", unsandboxed());
        }),
        (ToolState::ReconciledWithoutOutcome, |s, op| {
            intent(s, op, "user_shell", unsandboxed());
            reconciled(s, op);
        }),
        (ToolState::OwnershipUnknown, |s, op| {
            intent(s, op, "user_shell", unsandboxed());
            outcome_with_ownership(s, op, Ownership::Unknown);
        }),
    ];
    for (expected, build) in cases {
        assert_eq!(state_after(build), expected);
    }
}

#[test]
fn an_outcome_settles_and_an_acknowledged_ownership_settles_too() {
    let settled = state_after(|s, op| {
        intent(s, op, "user_shell", unsandboxed());
        outcome_with_ownership(s, op, Ownership::Known);
    });
    assert_eq!(settled, ToolState::Settled);
    let acknowledged = state_after(|s, op| {
        intent(s, op, "user_shell", unsandboxed());
        outcome_with_ownership(s, op, Ownership::Unknown);
        reconciled(s, op);
    });
    assert_eq!(acknowledged, ToolState::Settled);
}

fn confinement(tool: &str, sandbox: AppliedSandbox) -> bool {
    let mut session = Session::new();
    let op = shell_call(&mut session);
    intent(&mut session, op, tool, sandbox);
    session.replay().operations.tools[&op].is_confined()
}

#[test]
fn only_what_the_record_can_prove_stayed_inside_is_confined() {
    assert!(confinement("shell", sandboxed(false)));
    assert!(confinement("user_shell", sandboxed(false)));
    assert!(confinement("edit", unsandboxed()));
    assert!(confinement("write", unsandboxed()));
    assert!(
        !confinement("web_fetch", unsandboxed()),
        "a request may have reached its server"
    );
    assert!(
        !confinement("shell", sandboxed(true)),
        "the network was open"
    );
    assert!(!confinement("shell", unsandboxed()));
    assert!(
        !confinement("shell", unscoped()),
        "signals could reach outside the tree"
    );
    assert!(!confinement(
        "shell",
        AppliedSandbox {
            signals_scoped: None,
            ..sandboxed(false)
        }
    ));
    assert!(
        !confinement("git", sandboxed(false)),
        "a remote is not provable"
    );
    assert!(!confinement("delegate", unsandboxed()));
}

#[test]
fn a_tool_use_without_its_call_is_listed_and_one_with_it_is_not() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let blocks = vec![tool_use("a", json!({})), tool_use("b", json!({}))];
    let output = session.output(op, blocks);
    session.call("a", "shell", model_origin(output), "x");
    let uncalled = session.replay().operations.uncalled;
    assert_eq!(
        uncalled,
        [UncalledToolUse {
            output,
            index: 1,
            id: "b".to_owned(),
            name: "shell".to_owned(),
        }]
    );
}

#[test]
fn a_title_requests_tool_uses_need_no_call() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Title);
    session.output(op, vec![tool_use("a", json!({}))]);
    assert_eq!(session.replay().operations.uncalled, []);
}

fn compaction_started(session: &mut Session, episode: Seq, attempt: u32) -> Seq {
    let op = session.writer.next_seq();
    session.append(RecordBody::CompactionStarted(CompactionStarted {
        op,
        turn: 1,
        trigger: CompactionTrigger::Threshold,
        episode,
        attempt,
        request_op: Seq(op.0 + 1),
    }))
}

#[test]
fn compaction_attempts_count_within_their_episode() {
    let mut session = Session::new();
    let episode = compaction_started(&mut session, Seq(2), 1);
    session.append(RecordBody::CompactionFailed(CompactionFailed {
        op: episode,
        reason: CompactionFailure::NoHeadroom,
        tokens_before: 10,
        tokens_after: 10,
    }));
    let open = compaction_started(&mut session, episode, 2);
    let replay = session.replay();
    assert_eq!(replay.operations.next_compaction_attempt(episode), 3);
    assert_eq!(replay.operations.next_compaction_attempt(Seq(99)), 1);
    assert!(replay.operations.compactions[&episode].ended);
    assert!(!replay.operations.compactions[&open].ended);
}

#[test]
fn an_undo_without_its_outcome_is_open() {
    let mut session = Session::new();
    let op = session.writer.next_seq();
    session.append(RecordBody::UndoIntent(UndoIntent {
        op,
        checkpoint: Seq(1),
        paths: Vec::new(),
    }));
    let replay = session.replay();
    assert_eq!(replay.operations.undos[&op].outcome, None);
}

#[test]
fn an_acknowledgement_never_stands_in_for_a_verdict_and_the_first_verdict_counts() {
    let acknowledged = |session: &mut Session| {
        let op = shell_call(session);
        intent(session, op, "user_shell", unsandboxed());
        reconciled_with(session, op, None, "seen");
        op
    };
    let mut session = Session::new();
    let op = acknowledged(&mut session);
    let state = session.replay().operations.tools[&op].state();
    assert_eq!(state, ToolState::Uncertain, "no verdict, still uncertain");
    let mut session = Session::new();
    let op = acknowledged(&mut session);
    reconciled_as(&mut session, op, Verdict::Failed, "first");
    reconciled_as(&mut session, op, Verdict::Done, "second");
    reconciled_with(&mut session, op, None, "later");
    let replay = session.replay();
    let tool = &replay.operations.tools[&op];
    assert_eq!(tool.state(), ToolState::ReconciledWithoutOutcome);
    let kept = tool.reconciled.as_ref().unwrap();
    assert_eq!(
        (kept.verdict, kept.note.as_str()),
        (Some(Verdict::Failed), "first")
    );
}

#[test]
fn a_reconciliation_keeps_its_verdict_and_note_until_the_outcome() {
    for (verdict, note) in [
        (Verdict::Done, "it ran"),
        (Verdict::Failed, "it never started"),
    ] {
        let mut session = Session::new();
        let op = shell_call(&mut session);
        intent(&mut session, op, "user_shell", unsandboxed());
        reconciled_as(&mut session, op, verdict, note);
        let tool = &session.replay().operations.tools[&op];
        assert_eq!(tool.state(), ToolState::ReconciledWithoutOutcome);
        let kept = tool.reconciled.as_ref().unwrap();
        assert_eq!((kept.verdict, kept.note.as_str()), (Some(verdict), note));
    }
}

#[test]
fn a_started_process_keeps_its_supervisor_and_its_group_apart() {
    let mut session = Session::new();
    let op = shell_call(&mut session);
    intent(&mut session, op, "user_shell", unsandboxed());
    let supervisor = ProcessIdentity {
        pid: 41,
        start_time: 7,
        boot_id: "boot".to_owned(),
    };
    session.append(RecordBody::ProcessStarted(ProcessStarted {
        op,
        supervisor: supervisor.clone(),
        pgid: 42,
    }));
    let tool = &session.replay().operations.tools[&op];
    let started = tool.process.as_ref().unwrap();
    assert_eq!((started.supervisor.clone(), started.pgid), (supervisor, 42));
}

#[test]
fn a_successful_compaction_ends_its_attempt() {
    let mut session = Session::new();
    let op = compaction_started(&mut session, Seq(2), 1);
    session.append(RecordBody::Compaction(Compaction {
        op,
        summary: Spill::Inline("short".to_owned()),
        omitted: Vec::new(),
        paths_touched: Vec::new(),
        tokens_before: 10,
        tokens_after: 1,
    }));
    assert!(session.replay().operations.compactions[&op].ended);
}

#[test]
fn an_undo_keeps_its_outcome() {
    let mut session = Session::new();
    let op = session.writer.next_seq();
    session.append(RecordBody::UndoIntent(UndoIntent {
        op,
        checkpoint: Seq(1),
        paths: Vec::new(),
    }));
    let outcome = UndoOutcome {
        op,
        status: UndoStatus::Abandoned,
        restored: Vec::new(),
        deleted: Vec::new(),
        refused: Vec::new(),
    };
    session.append(RecordBody::UndoOutcome(outcome.clone()));
    assert_eq!(
        session.replay().operations.undos[&op].outcome,
        Some(outcome)
    );
}
