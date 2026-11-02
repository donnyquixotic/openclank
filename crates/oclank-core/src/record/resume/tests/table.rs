//! Each row of the transition table, the authority resume runs under, and
//! the record that closes it.

use super::*;

/// Resumes what `build` recorded after one model call and returns what
/// resume settled, leaving out the records every resume writes.
fn settle(build: impl FnOnce(&mut Builder, Seq)) -> (Vec<RecordBody>, Vec<ReconcileEntry>) {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    builder.settle_request(request, 1, "0.01");
    let output = builder.tool_uses(request, &["call_1"]);
    let op = builder.call(output, 0, "call_1", "shell");
    build(&mut builder, op);
    let fs = builder.crash();
    let from = last_seq(&fs);
    let resumed = resume_fs(&fs);
    // A call the user still has to settle has no result yet.
    if resumed.reconcile.is_empty() {
        every_tool_use_is_answered(&resumed.replay);
    }
    let reconcile = resumed.reconcile.clone();
    drop(resumed);
    let settled = written_after(&fs, from)
        .into_iter()
        .filter(|body| !matches!(body, RecordBody::Policy(_) | RecordBody::Resumed(_)))
        .collect();
    (settled, reconcile)
}

fn only_outcome(settled: &[RecordBody]) -> &ToolOutcome {
    let [RecordBody::ToolOutcome(outcome)] = settled else {
        panic!("expected one outcome, got {settled:?}");
    };
    outcome
}

fn assert_status(settled: &[RecordBody], status: ToolStatus, reason: Option<DenyReason>) {
    let outcome = only_outcome(settled);
    assert_eq!((outcome.status, outcome.reason), (status, reason));
}

fn entry(op: Seq, kind: ReconcileKind) -> ReconcileEntry {
    ReconcileEntry {
        session: session_id(),
        op: Some(op),
        kind,
    }
}

#[test]
fn a_call_never_evaluated_or_never_started_is_not_executed() {
    let resumed = Some(DenyReason::Resumed);
    let (settled, _) = settle(|_, _| {});
    assert_status(&settled, ToolStatus::NotExecuted, resumed);
    let (settled, _) = settle(|b, op| b.decide(op, Decision::Ask, None));
    assert_status(&settled, ToolStatus::NotExecuted, resumed);
    let (settled, _) = settle(|b, op| b.decide(op, Decision::Allow, None));
    assert_status(&settled, ToolStatus::NotExecuted, resumed);
    let (settled, _) = settle(|b, op| {
        b.decide(op, Decision::Ask, None);
        b.prompt(op);
        b.answer(op, Answer::Yes);
    });
    assert_status(&settled, ToolStatus::NotExecuted, resumed);
}

#[test]
fn a_deny_without_its_outcome_takes_the_reason_of_its_decision() {
    let (settled, reconcile) =
        settle(|b, op| b.decide(op, Decision::Deny, Some(PolicyDenial::ProtectedPath)));
    assert_status(
        &settled,
        ToolStatus::Denied,
        Some(DenyReason::ProtectedPath),
    );
    assert_eq!(reconcile, []);
}

#[test]
fn an_unanswered_prompt_expires_and_the_call_is_not_executed() {
    let (settled, _) = settle(|b, op| {
        b.decide(op, Decision::Ask, None);
        b.prompt(op);
    });
    let [
        RecordBody::ApprovalAnswered(answered),
        RecordBody::ToolOutcome(outcome),
    ] = &settled[..]
    else {
        panic!("expected an expiry and an outcome, got {settled:?}");
    };
    assert_eq!(answered.answer, Answer::Expired);
    assert_eq!(answered.intent_hash, hash());
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::NotExecuted, Some(DenyReason::Expired))
    );
}

#[test]
fn a_no_or_an_expiry_without_its_outcome_is_settled_by_the_answer() {
    let (settled, _) = settle(|b, op| {
        b.prompt(op);
        b.answer(op, Answer::No);
    });
    assert_status(&settled, ToolStatus::Denied, Some(DenyReason::User));
    let (settled, _) = settle(|b, op| {
        b.prompt(op);
        b.answer(op, Answer::Expired);
    });
    assert_status(&settled, ToolStatus::NotExecuted, Some(DenyReason::Expired));
}

#[test]
fn a_confined_interrupted_command_settles_with_a_note_and_no_prompt() {
    let (settled, reconcile) = settle(|b, op| {
        b.decide(op, Decision::Allow, None);
        b.intent(op, "shell", sandboxed(false));
        b.process(op);
    });
    let outcome = only_outcome(&settled);
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::Interrupted, Some(DenyReason::Resumed))
    );
    assert_eq!(
        outcome.result,
        Spill::Inline(
            "Interrupted by a crash and not run again. The command may still be running.\n\
             checked shell"
                .to_owned()
        )
    );
    assert_eq!(
        outcome.process,
        Some(ProcessOutcome {
            pgid: Some(41),
            reaped: false,
            ownership: Ownership::Unknown,
        })
    );
    assert_eq!(reconcile, [], "a confined effect needs no verdict");
}

#[test]
fn an_interrupted_edit_is_settled_from_what_the_inspector_found() {
    let (settled, reconcile) = settle(|b, op| b.intent(op, "edit", unsandboxed()));
    let outcome = only_outcome(&settled);
    assert_eq!(outcome.status, ToolStatus::Interrupted);
    assert_eq!(
        outcome.result,
        Spill::Inline("Interrupted by a crash and not run again.\nchecked edit".to_owned())
    );
    assert_eq!(outcome.process, None, "an edit runs no command");
    assert_eq!(reconcile, []);
}

#[test]
fn an_unconfined_effect_is_left_to_the_user_with_nothing_written() {
    for sandbox in [sandboxed(true), unsandboxed()] {
        let mut op = Seq(0);
        let (settled, reconcile) = settle(|b, call| {
            op = call;
            b.intent(call, "shell", sandbox);
        });
        assert_eq!(settled, []);
        assert_eq!(reconcile, [entry(op, ReconcileKind::UncertainEffect)]);
    }
    let mut op = Seq(0);
    let (settled, reconcile) = settle(|b, call| {
        op = call;
        b.intent(call, "git", sandboxed(false));
    });
    assert_eq!(settled, [], "a git remote is not provably confined");
    assert_eq!(reconcile, [entry(op, ReconcileKind::UncertainEffect)]);
}

#[test]
fn a_reconciled_operation_without_its_outcome_takes_the_users_verdict() {
    let (settled, reconcile) = settle(|b, op| {
        b.intent(op, "shell", unsandboxed());
        b.reconcile(op, "nothing was pushed");
    });
    let outcome = only_outcome(&settled);
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::Reconciled, None)
    );
    assert_eq!(
        outcome.result,
        Spill::Inline("The user settled this as failed: nothing was pushed".to_owned())
    );
    assert_eq!(reconcile, []);
}

#[test]
fn unknown_ownership_blocks_only_an_unconfined_operation() {
    let mut op = Seq(0);
    let (settled, reconcile) = settle(|b, call| {
        op = call;
        b.intent(call, "shell", unsandboxed());
        b.outcome(call, Some(Ownership::Unknown));
    });
    assert_eq!(settled, []);
    assert_eq!(reconcile, [entry(op, ReconcileKind::Ownership)]);

    let (settled, reconcile) = settle(|b, call| {
        b.intent(call, "shell", sandboxed(false));
        b.outcome(call, Some(Ownership::Unknown));
    });
    assert_eq!((settled, reconcile), (Vec::new(), Vec::new()));
}

#[test]
fn an_open_undo_is_left_to_the_user() {
    let mut op = Seq(0);
    let (settled, reconcile) = settle(|b, call| {
        b.outcome(call, None);
        op = b.undo();
    });
    assert_eq!(settled, []);
    assert_eq!(reconcile, [entry(op, ReconcileKind::Undo)]);
}

#[test]
fn an_open_compaction_fails_as_interrupted_and_its_attempt_counts() {
    let mut op = Seq(0);
    let (settled, _) = settle(|b, call| {
        b.outcome(call, None);
        op = b.compaction();
    });
    assert_eq!(
        settled,
        [RecordBody::CompactionFailed(CompactionFailed {
            op,
            reason: CompactionFailure::Interrupted,
            tokens_before: 0,
            tokens_after: 0,
        })]
    );
}

#[test]
fn an_open_attempt_keeps_its_whole_reservation_as_uncertain() {
    let mut retry = Seq(0);
    let (settled, _) = settle(|b, call| {
        b.outcome(call, None);
        retry = b.reserve(Purpose::Turn, "0.25");
        b.append(RecordBody::RequestOutcome(RequestOutcome {
            op: retry,
            attempt: 1,
            status: RequestStatus::Error,
            error: None,
            usage: Usage::default(),
            accounting: Accounting::Uncertain,
            cost_usd: Cost {
                charged: Money::ZERO,
                uncertain: money("0.25"),
            },
            stop_reason: None,
        }));
        b.reserve_attempt(retry, 2, Purpose::Turn, "0.5");
    });
    let [RecordBody::RequestOutcome(outcome)] = &settled[..] else {
        panic!("expected one request outcome, got {settled:?}");
    };
    assert_eq!((outcome.op, outcome.attempt), (retry, 2));
    assert_eq!(outcome.status, RequestStatus::Interrupted);
    assert_eq!(outcome.accounting, Accounting::Interrupted);
    assert!(!outcome.usage.reported);
    assert_eq!(
        outcome.cost_usd,
        Cost {
            charged: Money::ZERO,
            uncertain: money("0.5"),
        }
    );
}

#[test]
fn a_tool_use_without_its_call_gets_one_and_is_not_executed() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    let output = builder.tool_uses(request, &["call_1", "call_2"]);
    let first = builder.call(output, 0, "call_1", "shell");
    let fs = builder.crash();
    let from = last_seq(&fs);
    let resumed = resume_fs(&fs);
    every_tool_use_is_answered(&resumed.replay);
    drop(resumed);
    let written = written_after(&fs, from);
    let call = written.iter().find_map(|body| match body {
        RecordBody::ToolCall(call) => Some(call),
        _ => None,
    });
    let call = call.expect("the missing call is written");
    assert_eq!(call.call_id, "call_2");
    assert_eq!(call.origin, Origin::Model { output, index: 1 });
    assert_eq!(call.args_display, r#"{"cmd":"call_2"}"#);
    let settled: Vec<_> = outcomes(&written).iter().map(|o| o.op).collect();
    assert_eq!(
        settled,
        [first, call.op],
        "settled in the order of their ops"
    );
}

#[test]
fn the_turn_a_crash_cut_ends_interrupted_with_what_it_spent() {
    let mut builder = Builder::new(PermissionMode::Ask);
    builder.turn(1);
    let first = builder.reserve(Purpose::Turn, "0.1");
    builder.settle_request(first, 1, "0.02");
    builder.reserve(Purpose::Turn, "0.3");
    builder.reserve(Purpose::Compaction, "0.05");
    let fs = builder.crash();
    let from = last_seq(&fs);
    let resumed = resume_fs(&fs);
    assert_eq!(resumed.replay.open_turn, None);
    drop(resumed);
    let finished = written_after(&fs, from)
        .into_iter()
        .find_map(|body| match body {
            RecordBody::TurnFinished(finished) => Some(finished),
            _ => None,
        })
        .expect("the turn is finished");
    assert_eq!(finished.turn, 1);
    assert_eq!(finished.reason, TurnEnd::Interrupted);
    assert_eq!(
        finished.steps, 2,
        "two turn requests; compaction is no step"
    );
    assert_eq!((finished.usage.input, finished.usage.output), (5, 2));
    assert_eq!(
        finished.cost_usd,
        Cost {
            charged: money("0.02"),
            uncertain: money("0.35"),
        }
    );
}

fn resumed_policy(fs: &SimFs, invocation: &Invocation) -> (Policy, bool) {
    let from = last_seq(fs);
    let resumed = try_resume_with(fs, invocation).unwrap();
    let lowered = resumed.lowered_to_ask;
    drop(resumed);
    let policy = written_after(fs, from)
        .into_iter()
        .find_map(|body| match body {
            RecordBody::Policy(policy) => Some(policy),
            _ => None,
        })
        .expect("a policy for this invocation");
    (policy, lowered)
}

#[test]
fn the_sandbox_exemption_comes_from_this_invocation_only() {
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &invocation());
    assert_eq!(policy.source, ConfigSource::Resume);
    assert!(!policy.no_sandbox_flag, "the recorded flag is history");
    assert_eq!(policy.sandbox, sandbox(true));
    assert_eq!(policy.mode, PermissionMode::FullAuto);
    assert_eq!(policy.protected_paths, [".env"]);
    assert!(!lowered);
}

#[test]
fn full_auto_without_a_sandbox_is_lowered_to_ask_unless_this_invocation_exempts_it() {
    let unavailable = Invocation {
        sandbox: sandbox(false),
        no_sandbox: false,
    };
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &unavailable);
    assert_eq!((policy.mode, lowered), (PermissionMode::Ask, true));

    let exempt = Invocation {
        no_sandbox: true,
        ..unavailable
    };
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &exempt);
    assert_eq!((policy.mode, lowered), (PermissionMode::FullAuto, false));
    assert!(policy.no_sandbox_flag);
}

#[test]
fn the_resumed_record_lists_what_is_left_and_what_is_queued() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    let output = builder.tool_uses(request, &["call_1"]);
    let op = builder.call(output, 0, "call_1", "shell");
    builder.intent(op, "shell", unsandboxed());
    let queued = builder.input("later", InputState::Queued);
    let fs = builder.crash();
    let from = last_seq(&fs);
    let resumed = resume_fs(&fs);
    assert_eq!(resumed.replay.queued_inputs, [queued]);
    drop(resumed);
    let written = written_after(&fs, from);
    let Some(RecordBody::Resumed(record)) = written.last() else {
        panic!("resume ends with its record, got {written:?}");
    };
    assert_eq!(record.from_seq, from);
    assert!(!record.repaired);
    assert_eq!(
        record.reconcile,
        [entry(op, ReconcileKind::UncertainEffect)]
    );
    assert_eq!(record.queued_inputs, [queued]);
    assert_eq!(record.payloads_missing, Vec::<String>::new());
}

#[test]
fn resuming_again_settles_nothing_twice() {
    let fs = sweeps::cut_session();
    drop(resume_fs(&fs));
    let from = last_seq(&fs);
    drop(resume_fs(&fs));
    let written = written_after(&fs, from);
    assert!(
        matches!(
            &written[..],
            [RecordBody::Policy(_), RecordBody::Resumed(_)]
        ),
        "only the records of the invocation, got {written:?}"
    );
}

#[test]
fn a_repaired_tail_is_reported_in_the_resumed_record() {
    let fs = Builder::new(PermissionMode::Ask).crash();
    let segment = layout().segment(1);
    let mut bytes = fs.snapshot()[&segment].clone();
    bytes.extend_from_slice(br#"{"seq":3,"at":"#);
    fs.put(&segment, &bytes);
    let resumed = resume_fs(&fs);
    assert!(resumed.repaired);
    drop(resumed);
    let records = records_of(&fs);
    let Some(RecordBody::Resumed(record)) = records.last().map(|r| &r.body) else {
        panic!("resume ends with its record");
    };
    assert!(record.repaired);
}

/// An input whose attachments all name payloads that are gone.
fn input_with_missing_attachments(builder: &mut Builder, count: usize) -> Seq {
    let seq = builder.writer.next_seq();
    let attachments = (0..count)
        .map(|n| Attachment {
            path: format!("f{n}"),
            kind: AttachmentKind::File,
            body: AttachmentBody::Payload(PayloadRef {
                payload: PayloadKey::of_field(seq, &format!("attachment-{n}")).unwrap(),
                bytes: 1,
                hash: hash(),
            }),
            hash: hash(),
        })
        .collect();
    builder.append(RecordBody::UserInput(UserInput {
        text: "look".to_owned(),
        attachments,
        images: Vec::new(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    }))
}

#[test]
fn lists_too_long_for_one_record_are_cut_and_counted_and_resume_still_succeeds() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let inputs: Vec<Seq> = (0..20)
        .map(|_| input_with_missing_attachments(&mut builder, 1000))
        .collect();
    builder.append(RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs,
        policy: Seq(2),
        bindings: Seq(2),
        depth: 0,
        context: ContextSummary {
            prefix_hash: hash(),
            estimated_tokens: 0,
        },
    }));
    let queued = 15_000;
    for _ in 0..queued {
        builder.input("later", InputState::Queued);
    }
    let fs = builder.crash();
    for _ in 0..2 {
        let resumed = resume_fs(&fs);
        assert_eq!(resumed.replay.payloads_missing.len(), 20_000);
        assert_eq!(resumed.replay.queued_inputs.len(), queued);
        drop(resumed);
        let records = records_of(&fs);
        let Some(RecordBody::Resumed(record)) = records.last().map(|r| &r.body) else {
            panic!("resume ends with its record");
        };
        let omitted = record.omitted.expect("the lists were cut");
        assert_eq!(
            record.payloads_missing.len() as u64 + omitted.payloads_missing,
            20_000
        );
        assert_eq!(
            record.queued_inputs.len() as u64 + omitted.queued_inputs,
            queued as u64
        );
        assert_eq!(omitted.reconcile, 0);
        assert!(omitted.payloads_missing > 0 && omitted.queued_inputs > 0);
        assert_eq!(record.queued_inputs[0], resumed_first_queued(&records));
    }
}

fn resumed_first_queued(records: &[Record]) -> Seq {
    records
        .iter()
        .find(|record| {
            matches!(&record.body, RecordBody::UserInput(input) if input.state == InputState::Queued)
        })
        .unwrap()
        .seq
}

#[test]
fn a_call_written_for_a_tool_use_near_the_line_bound_still_fits() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    let id = "i".repeat(210_000);
    let args = json!({"x": "\"".repeat(25_000)});
    let output = builder.append(RecordBody::ModelOutput(ModelOutput {
        op: request,
        attempt: 1,
        content: vec![StoredBlock::ToolUse {
            id: id.clone(),
            name: "shell".to_owned(),
            disposition: Disposition::Executable,
            args: Spill::Inline(serde_json::from_value(args).unwrap()),
            display: None,
        }],
        partial: false,
        truncated_output: false,
    }));
    let fs = builder.crash();
    let from = last_seq(&fs);
    for _ in 0..2 {
        let resumed = resume_fs(&fs);
        every_tool_use_is_answered(&resumed.replay);
    }
    let written = written_after(&fs, from);
    let calls: Vec<_> = written
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect();
    let [call] = &calls[..] else {
        panic!("one call, written once, got {}", calls.len());
    };
    assert_eq!(call.call_id, id);
    assert_eq!(call.origin, Origin::Model { output, index: 0 });
    assert!(call.args_display.starts_with(r#"{"x":"\"\""#));
    assert!(call.args_display.ends_with(" [cut]"));
    let escaped = serde_json::to_string(&call.args_display).unwrap();
    assert!(escaped.len() <= 1024 + 2, "{} bytes", escaped.len());
}

#[test]
fn a_call_whose_id_leaves_no_room_gets_no_display() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    let output = builder.append(RecordBody::ModelOutput(ModelOutput {
        op: request,
        attempt: 1,
        content: vec![StoredBlock::ToolUse {
            id: "i".repeat(MAX_LINE_BYTES - 300),
            name: "shell".to_owned(),
            disposition: Disposition::Executable,
            args: Spill::Inline(serde_json::from_value(json!({"cmd": "ls"})).unwrap()),
            display: None,
        }],
        partial: false,
        truncated_output: false,
    }));
    let fs = builder.crash();
    let from = last_seq(&fs);
    drop(resume_fs(&fs));
    let call = written_after(&fs, from)
        .into_iter()
        .find_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call),
            _ => None,
        })
        .expect("the call is written");
    assert_eq!(call.origin, Origin::Model { output, index: 0 });
    assert_eq!(call.args_display, "");
}
