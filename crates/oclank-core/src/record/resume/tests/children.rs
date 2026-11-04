//! The child sessions that open delegates spawned.

use std::collections::BTreeMap;

use super::*;

mod read_identity;
mod read_proof;
mod read_state;

fn rule() -> Rule {
    Rule(serde_json::from_value(json!({"executable": "/usr/bin/cargo"})).unwrap())
}

/// A root session cut while its delegate `d`, with a cap of 1, ran.
fn delegating() -> (Builder, Seq) {
    let mut root = Builder::new(PermissionMode::Ask);
    root.turn(1);
    let request = root.reserve(Purpose::Turn, "0.1");
    root.settle_request(request, 1, "0.01");
    let output = root.tool_uses(request, &["d"]);
    let op = root.call(output, 0, "d", "delegate");
    root.decide(op, Decision::Allow, None);
    root.append(RecordBody::ToolIntent(ToolIntent {
        after: None,
        read_execution: None,
        op,
        tool: "delegate".to_owned(),
        args: Spill::Inline(JsonObject::new()),
        intent_hash: hash(),
        cwd: "/work/proj".to_owned(),
        preimage: Some(None),
        observed_absent: Vec::new(),
        sandbox: unsandboxed(),
        env_policy: hash(),
        timeout_ms: 10,
        policy: Seq(2),
        child: Some(Some(child_id())),
        child_budget_usd: Some(Some(money("1"))),
    }));
    (root, op)
}

/// One child turn: a settled attempt that said `text` and edited `paths`
/// through one call per list, then an attempt of 0.3 the crash left open.
fn child_turn(child: &mut Builder, text: &str, paths: &[&[&str]]) {
    child.turn(1);
    let request = child.reserve(Purpose::Turn, "0.2");
    child.settle_request(request, 1, "0.02");
    let mut content = vec![StoredBlock::Text {
        text: Spill::Inline(text.to_owned()),
    }];
    content.extend((0..paths.len()).map(|n| StoredBlock::ToolUse {
        id: format!("e{n}"),
        name: "edit".to_owned(),
        disposition: Disposition::Executable,
        args: Spill::Inline(JsonObject::new()),
        display: None,
    }));
    let output = child.append(RecordBody::ModelOutput(ModelOutput {
        op: request,
        attempt: 1,
        content,
        partial: false,
        truncated_output: false,
    }));
    for (index, touched) in (1..).zip(paths) {
        let op = child.call(output, index, &format!("e{}", index - 1), "edit");
        edited(child, op, touched);
    }
    child.reserve(Purpose::Turn, "0.3");
}

fn edited(builder: &mut Builder, op: Seq, paths: &[&str]) {
    let touched = paths
        .iter()
        .map(|path| Touched {
            path: (*path).to_owned(),
            before: Some(hash()),
            after: Some(hash()),
            mode_before: Some(Mode::Regular),
            mode_after: Some(Mode::Regular),
        })
        .collect();
    builder.append(RecordBody::ToolOutcome(ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 1,
        result: Spill::Inline("edited".to_owned()),
        capture: None,
        touched: Some(touched),
        process: None,
        edit: None,
        envelope: None,
    }));
}

/// A child call answered `always`, cut before the rules file and its root
/// closure; the call never started.
fn always_in_child(child: &mut Builder) -> Seq {
    let request = child.reserve(Purpose::Turn, "0.1");
    child.settle_request(request, 1, "0.01");
    let output = child.tool_uses(request, &["c"]);
    let op = child.call(output, 0, "c", "shell");
    child.decide(op, Decision::Ask, None);
    child.prompt(op);
    child.answer_with(op, Answer::Always, Some(rule()))
}

/// The root's closure of the child's answer, as the live transaction or
/// session start writes it.
fn closure(answer: Seq, declined: Option<GrantDecline>, rules: Vec<Rule>) -> RecordBody {
    RecordBody::Policy(Policy {
        mode: PermissionMode::Ask,
        rules,
        deny_rules: Vec::new(),
        protected_paths: vec![".env".to_owned()],
        secret_exclusions: None,
        sandbox: sandbox(true),
        no_sandbox_flag: false,
        source: ConfigSource::AlwaysAnswer,
        from_answer: Some(SessionSeq {
            session: child_id(),
            seq: answer,
        }),
        declined,
    })
}

fn crash_both(root: Builder, mut child: Builder) -> SimFs {
    child.writer.sync_pending().unwrap();
    drop(child);
    root.crash()
}

fn child_records_of(fs: &SimFs) -> Vec<Record> {
    open(
        Arc::new(fs.clone()),
        Arc::new(Redactor::new()),
        child_layout(),
    )
    .unwrap()
    .records
}

fn delegate_outcomes(fs: &SimFs, op: Seq) -> Vec<ToolOutcome> {
    records_of(fs)
        .into_iter()
        .filter_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == op => Some(outcome),
            _ => None,
        })
        .collect()
}

fn child_copies(records: &[Record]) -> Vec<Policy> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) if policy.source == ConfigSource::ParentUpdate => {
                Some(policy.clone())
            }
            _ => None,
        })
        .collect()
}

fn unreadable() -> ReconcileEntry {
    ReconcileEntry {
        session: child_id(),
        op: None,
        kind: ReconcileKind::Unreadable,
    }
}

#[test]
fn a_settled_child_settles_its_delegate_with_its_findings_paths_and_totals() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    child_turn(
        &mut child,
        "half done",
        &[&["a.rs", "b.rs"], &["b.rs", "c.rs"]],
    );
    let fs = crash_both(root, child);
    let resumed = resume_fs(&fs);
    assert_eq!(resumed.reconcile, []);
    let ledger = resumed.replay.ledger;
    assert_eq!(
        (ledger.charged, ledger.uncertain),
        (money("0.03"), money("0.3")),
        "the child's totals and its interrupted reservation replace the cap"
    );
    drop(resumed);

    let [outcome] = delegate_outcomes(&fs, op).try_into().unwrap();
    assert_eq!(outcome.status, ToolStatus::Reconciled);
    let Spill::Inline(result) = &outcome.result else {
        panic!("a short result stays inline");
    };
    assert!(result.ends_with("\nhalf done"), "{result}");
    let envelope = outcome.envelope.unwrap();
    assert_eq!(envelope.status, EnvelopeStatus::Interrupted);
    assert_eq!(envelope.findings, Spill::Inline("half done".to_owned()));
    assert_eq!(envelope.paths, ["a.rs", "b.rs", "c.rs"]);
    assert_eq!(envelope.paths_omitted, 0);
    assert_eq!(envelope.transcript, child_id());
    assert_eq!((envelope.usage.input, envelope.usage.output), (5, 2));

    let written: Vec<_> = child_records_of(&fs)
        .into_iter()
        .map(|record| record.body)
        .collect();
    assert!(written.iter().any(|body| matches!(
        body,
        RecordBody::RequestOutcome(o) if o.accounting == Accounting::Interrupted
    )));
    assert!(written.iter().any(|body| matches!(
        body,
        RecordBody::TurnFinished(f) if f.reason == TurnEnd::Interrupted
    )));
    assert!(
        !written
            .iter()
            .any(|body| matches!(body, RecordBody::Resumed(_))),
        "a child is never resumed on its own"
    );
}

#[test]
fn a_further_resume_reads_the_envelope_and_never_the_child() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    child_turn(&mut child, "half done", &[&["a.rs"]]);
    let fs = crash_both(root, child);
    let first = resume_fs(&fs).replay.ledger;
    let child_dir = child_layout().dir().to_owned();
    fs.remove_dir_for_test(&child_dir);
    let again = resume_fs(&fs);
    assert_eq!(again.reconcile, []);
    assert_eq!(again.replay.ledger, first);
    drop(again);
    assert_eq!(delegate_outcomes(&fs, op).len(), 1);
}

#[test]
fn a_child_with_an_uncertain_effect_blocks_the_parent_through_its_list() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    child.turn(1);
    let request = child.reserve(Purpose::Turn, "0.2");
    child.settle_request(request, 1, "0.02");
    let output = child.tool_uses(request, &["s"]);
    let call = child.call(output, 0, "s", "shell");
    child.decide(call, Decision::Allow, None);
    child.intent(call, "shell", unsandboxed());
    let fs = crash_both(root, child);
    for _ in 0..2 {
        let resumed = resume_fs(&fs);
        assert_eq!(
            resumed.reconcile,
            [ReconcileEntry {
                session: child_id(),
                op: Some(call),
                kind: ReconcileKind::UncertainEffect,
            }]
        );
        assert_eq!(resumed.replay.ledger.uncertain, money("1"), "the cap");
        let entries = resumed.reconcile.clone();
        drop(resumed);
        let Some(RecordBody::Resumed(record)) = records_of(&fs).pop().map(|r| r.body) else {
            panic!("resume ends with its record");
        };
        assert_eq!(record.reconcile, entries);
        assert_eq!(delegate_outcomes(&fs, op), []);
    }
    let turns = child_records_of(&fs)
        .into_iter()
        .filter(|record| matches!(record.body, RecordBody::TurnFinished(_)))
        .count();
    assert_eq!(turns, 1, "the child's open turn is closed once");
}

#[test]
fn a_child_that_was_never_created_is_unreadable_and_keeps_its_cap() {
    let (root, op) = delegating();
    let fs = root.crash();
    for _ in 0..2 {
        let resumed = resume_fs(&fs);
        assert_eq!(resumed.reconcile, [unreadable()]);
        assert_eq!(resumed.replay.ledger.uncertain, money("1"));
        drop(resumed);
        assert_eq!(delegate_outcomes(&fs, op), []);
    }
}

#[test]
fn a_corrupt_child_is_unreadable() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    child_turn(&mut child, "half done", &[]);
    let fs = crash_both(root, child);
    let segment = child_layout().segment(1);
    let mut bytes = fs.snapshot()[&segment].clone();
    bytes.extend_from_slice(b"{\"seq\":99}\n");
    fs.put(&segment, &bytes);
    let resumed = resume_fs(&fs);
    assert_eq!(resumed.reconcile, [unreadable()]);
    drop(resumed);
    assert_eq!(delegate_outcomes(&fs, op), []);
}

#[test]
fn a_child_naming_another_parent_op_is_unreadable_and_left_unsettled() {
    let (root, op) = delegating();
    let mut child = root.child(Seq(op.0 + 1));
    child_turn(&mut child, "half done", &[]);
    let fs = crash_both(root, child);
    let before = child_records_of(&fs);
    let resumed = resume_fs(&fs);
    assert_eq!(resumed.reconcile, [unreadable()]);
    drop(resumed);
    assert_eq!(child_records_of(&fs), before, "nothing was settled in it");
}

#[test]
fn a_child_always_answer_is_stored_for_the_root_and_the_delegate_waits_for_its_closure() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    let answer = always_in_child(&mut child);
    let fs = crash_both(root, child);
    let rules = Rules::default();
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let redactor = Arc::new(Redactor::new());
    let resumed = resume(&effects, &redactor, &layout(), &Found, &rules).unwrap();
    assert_eq!(
        resumed.grants,
        [GrantClosure {
            answer: SessionSeq {
                session: child_id(),
                seq: answer,
            },
            declined: None,
        }],
        "closed for the root with provenance to the child's answer"
    );
    assert_eq!(resumed.reconcile, []);
    assert_eq!(resumed.replay.ledger.uncertain, money("1"), "the cap");
    drop(resumed);
    assert_eq!(*rules.stored.lock().unwrap(), [rule()]);
    assert_eq!(delegate_outcomes(&fs, op), []);
    assert_eq!(child_copies(&child_records_of(&fs)), []);
}

#[test]
fn a_child_answer_whose_rule_cannot_be_shown_durable_is_named_and_the_delegate_waits() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    let answer = always_in_child(&mut child);
    let fs = crash_both(root, child);
    let rules = Rules {
        fail: true,
        ..Rules::default()
    };
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let redactor = Arc::new(Redactor::new());
    let resumed = resume(&effects, &redactor, &layout(), &Found, &rules).unwrap();
    let pending: Vec<SessionSeq> = resumed.pending_grants.iter().map(|p| p.answer).collect();
    assert_eq!(
        pending,
        [SessionSeq {
            session: child_id(),
            seq: answer,
        }]
    );
    drop(resumed);
    assert_eq!(delegate_outcomes(&fs, op), []);
}

#[test]
fn a_root_closure_without_its_child_copy_is_copied_then_the_delegate_settles() {
    for declined in [None, Some(GrantDecline::NoRoom)] {
        let (mut root, op) = delegating();
        let mut child = root.child(op);
        let answer = always_in_child(&mut child);
        let RecordBody::Policy(mut original) = closure(answer, declined, vec![rule()]) else {
            unreachable!();
        };
        original.secret_exclusions =
            Some(crate::permissions::SecretExclusions::new(["private/**"
                .parse()
                .unwrap()]));
        let closure_seq = root.append(RecordBody::Policy(original));
        let fs = crash_both(root, child);
        let rules = Rules::default();
        let effects: Arc<dyn Effects> = Arc::new(fs.clone());
        let redactor = Arc::new(Redactor::new());
        let resumed = resume(&effects, &redactor, &layout(), &Found, &rules).unwrap();
        assert!(
            resumed.grants.is_empty(),
            "merging and closing nothing again"
        );
        drop(resumed);
        assert_eq!(*rules.calls.lock().unwrap(), 0);
        let original = records_of(&fs)
            .into_iter()
            .find_map(|record| match record.body {
                RecordBody::Policy(policy) if record.seq == closure_seq => Some(policy),
                _ => None,
            })
            .expect("the closure");
        let [copy] = child_copies(&child_records_of(&fs)).try_into().unwrap();
        assert_eq!(
            copy,
            Policy {
                source: ConfigSource::ParentUpdate,
                ..original
            },
            "verbatim apart from source"
        );
        assert_eq!(delegate_outcomes(&fs, op).len(), 1);
    }
}

#[test]
fn a_copy_of_a_closure_at_the_load_bound_fits_a_child_with_longer_seqs() {
    let (mut root, op) = delegating();
    let mut child = root.child(op);
    for _ in 0..1000 {
        child.input("later", InputState::Queued);
    }
    let answer = always_in_child(&mut child);
    // Lists whose JSON sums to exactly the 192 KiB the policy bound allows:
    // rules up to just short of it, then the last one padded to the byte.
    let bound = 192 * 1024;
    let lists = |rules: &[Rule]| {
        let RecordBody::Policy(policy) = closure(answer, None, rules.to_vec()) else {
            unreachable!("a closure is a policy");
        };
        [
            serde_json::to_vec(&policy.rules).unwrap().len(),
            serde_json::to_vec(&policy.deny_rules).unwrap().len(),
            serde_json::to_vec(&policy.protected_paths).unwrap().len(),
        ]
        .iter()
        .sum::<usize>()
    };
    let named = |n: usize, pad: usize| {
        let name = format!("/usr/bin/tool-{n:0>width$}", width = 40 + pad);
        Rule(serde_json::from_value(json!({"executable": name})).unwrap())
    };
    let mut rules = Vec::new();
    let mut size = lists(&rules);
    while size < bound - 128 {
        let rule = named(rules.len(), 0);
        size += serde_json::to_vec(&rule).unwrap().len() + 1;
        rules.push(rule);
    }
    let last = rules.len() - 1;
    let short = bound - lists(&rules);
    rules[last] = named(last, short);
    assert_eq!(lists(&rules), bound);
    root.append(closure(answer, None, rules));
    let fs = crash_both(root, child);
    drop(resume_fs(&fs));
    assert_eq!(child_copies(&child_records_of(&fs)).len(), 1);
    assert_eq!(delegate_outcomes(&fs, op).len(), 1);
}

#[test]
fn a_child_at_its_maxima_settles_with_its_paths_cut_and_its_findings_spilled() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    let names: Vec<Vec<String>> = (0..4)
        .map(|list| {
            (0..500)
                .map(|n| format!("src/{list}/{n:0>90}.rs"))
                .collect()
        })
        .collect();
    let lists: Vec<Vec<&str>> = names
        .iter()
        .map(|list| list.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = lists.iter().map(Vec::as_slice).collect();
    let findings = "f".repeat(MAX_LINE_BYTES);
    child_turn(&mut child, &findings, &slices);
    let fs = crash_both(root, child);
    drop(resume_fs(&fs));
    let [outcome] = delegate_outcomes(&fs, op).try_into().unwrap();
    assert!(matches!(outcome.result, Spill::Spilled(_)));
    let envelope = outcome.envelope.unwrap();
    let Spill::Spilled(spilled) = &envelope.findings else {
        panic!("findings past the inline bound spill");
    };
    assert_eq!(
        fs.snapshot()[&layout().payload(&spilled.payload)],
        findings.as_bytes()
    );
    assert_eq!(envelope.paths.len() as u64 + envelope.paths_omitted, 2000);
    assert!(envelope.paths_omitted > 0);
    assert!(serde_json::to_vec(&envelope.paths).unwrap().len() <= 64 * 1024);
    assert_eq!(envelope.paths[0], names[0][0], "the leading paths are kept");
}

#[test]
fn paths_whose_json_is_exactly_at_the_bound_all_fit_and_one_byte_more_does_not() {
    // Sixteen paths whose array is 1 + 16 × (length + 2 quotes + 1 comma or
    // bracket) bytes: 65,536 with these lengths, 65,537 with the last one
    // byte longer.
    for (last, kept) in [(4092, 16), (4093, 15)] {
        let (root, op) = delegating();
        let mut child = root.child(op);
        let names: Vec<String> = (0..16)
            .map(|n| {
                let len = if n == 15 { last } else { 4093 };
                format!("{n:0>len$}")
            })
            .collect();
        let list: Vec<&str> = names.iter().map(String::as_str).collect();
        child_turn(&mut child, "done", &[&list]);
        let fs = crash_both(root, child);
        drop(resume_fs(&fs));
        let [outcome] = delegate_outcomes(&fs, op).try_into().unwrap();
        let envelope = outcome.envelope.unwrap();
        assert_eq!(
            (envelope.paths.len(), envelope.paths_omitted),
            (kept, 16 - kept as u64)
        );
        assert!(serde_json::to_vec(&envelope.paths).unwrap().len() <= 64 * 1024);
    }
}

#[test]
fn a_closure_whose_text_became_a_known_credential_is_still_copied_verbatim() {
    let secret = "abcdefgh-later-known";
    let (mut root, op) = delegating();
    let mut child = root.child(op);
    let answer = always_in_child(&mut child);
    let RecordBody::Policy(mut policy) = closure(answer, None, vec![rule()]) else {
        unreachable!("a closure is a policy");
    };
    policy.protected_paths.push(secret.to_owned());
    root.append(RecordBody::Policy(policy.clone()));
    let fs = crash_both(root, child);
    let mut knowing = Redactor::new();
    knowing.add_known_value(secret).unwrap();
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let knowing = Arc::new(knowing);
    for _ in 0..2 {
        drop(resume(&effects, &knowing, &layout(), &Found, &Rules::default()).unwrap());
    }
    let [copy] = child_copies(&child_records_of(&fs)).try_into().unwrap();
    assert_eq!(
        copy,
        Policy {
            source: ConfigSource::ParentUpdate,
            ..policy
        }
    );
    assert_eq!(delegate_outcomes(&fs, op).len(), 1);
}

mod reconcile;
mod sweeps;
