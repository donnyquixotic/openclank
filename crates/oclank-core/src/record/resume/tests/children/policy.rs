use super::super::grants::always_answered;
use super::*;

fn recovered(fs: &SimFs, rules: &Rules) -> ResumedSession {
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

fn candidate() -> Policy {
    let mut policy = crate::permissions::builtin_policy(PermissionMode::Ask, sandbox(false));
    policy.rules = vec![rule()];
    policy.lowered_from = Some(PermissionMode::AutoEdit);
    policy.source = ConfigSource::Command;
    policy.from_answer = Some(SessionSeq {
        session: child_id(),
        seq: Seq(999),
    });
    policy.declined = Some(GrantDecline::NoRoom);
    policy
}

fn final_policy() -> Policy {
    Policy {
        source: ConfigSource::Resume,
        from_answer: None,
        declined: None,
        ..candidate()
    }
}

fn child_grant() -> (SimFs, Seq, Seq) {
    let (root, parent) = delegating();
    let mut child = root.child(parent);
    let answer = always_in_child(&mut child);
    (crash_both(root, child), parent, answer)
}

fn closures(records: &[Record], answer: SessionSeq) -> Vec<&Policy> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) if policy.from_answer == Some(answer) => Some(policy),
            _ => None,
        })
        .collect()
}

fn visible_policies(fs: &SimFs, layout: &Layout) -> Vec<Policy> {
    // A crash snapshot may end in a torn record.
    let snapshot = fs.snapshot();
    snapshot[&layout.segment(1)]
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Record>(line).ok())
        .filter_map(|record| match record.body {
            RecordBody::Policy(policy) => Some(policy),
            _ => None,
        })
        .collect()
}

fn assert_published(fs: &SimFs, parent: Seq, answer: Seq) {
    let key = SessionSeq {
        session: child_id(),
        seq: answer,
    };
    let root = records_of(fs);
    let child = child_records_of(fs);
    let root_closures = closures(&root, key);
    let copies = closures(&child, key);
    assert_eq!(root_closures.len(), 1);
    assert_eq!(copies.len(), 1);
    assert_eq!(
        copies[0],
        &Policy {
            source: ConfigSource::ParentUpdate,
            ..root_closures[0].clone()
        }
    );
    assert_eq!(delegate_outcomes(fs, parent).len(), 1);
    let RecordBody::Policy(last) = &root
        .iter()
        .rev()
        .find(|record| matches!(record.body, RecordBody::Policy(_)))
        .unwrap()
        .body
    else {
        unreachable!()
    };
    assert_eq!(last, &final_policy());
}

#[test]
fn root_closures_and_unchanged_resume_policies_are_durable_and_normalized() {
    let (fs, _, answer) = always_answered(Some(rule()));
    let mut resumed = recovered(&fs, &Rules::default());
    let key = SessionSeq {
        session: session_id(),
        seq: answer,
    };
    let first = resumed.publish_policy(candidate()).unwrap();
    let root = resumed.records();
    let closed = closures(root, key);
    assert_eq!(closed.len(), 1);
    assert_eq!(
        (closed[0].source, closed[0].declined),
        (ConfigSource::AlwaysAnswer, None)
    );
    assert_eq!(closed[0].lowered_from, Some(PermissionMode::AutoEdit));
    let second = resumed.publish_policy(candidate()).unwrap();
    assert!(second > first);
    for seq in [first, second] {
        assert_eq!(
            resumed
                .records()
                .iter()
                .find(|record| record.seq == seq)
                .unwrap()
                .body,
            RecordBody::Policy(final_policy())
        );
    }
    assert_eq!(closures(resumed.records(), key).len(), 1);
    assert_eq!(resumed.records().iter().filter(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.source==ConfigSource::Resume)).count(), 2);
    assert_eq!(
        resumed.replay,
        Replay::fold(resumed.records(), &Payloads::new(&fs, &layout())).unwrap()
    );
    resumed.sync_pending().unwrap();
    let expected = resumed.records().to_vec();
    drop(resumed);
    assert_eq!(records_of(&fs), expected);
}

#[test]
fn child_closures_copies_and_final_policy_precede_delegate_completion() {
    for decline in [
        None,
        Some(GrantDecline::Credential),
        Some(GrantDecline::Invalid),
        Some(GrantDecline::NoRoom),
    ] {
        let (fs, parent, answer) = child_grant();
        let mut resumed = recovered(
            &fs,
            &Rules {
                decline,
                ..Rules::default()
            },
        );
        assert!(resumed.replay.operations.tools[&parent].outcome.is_none());
        let automatic = resumed.automatic_closures();
        let final_policy = resumed.publish_policy(candidate()).unwrap();
        assert_eq!(resumed.automatic_closures(), automatic + 1);
        let outcome_seq = resumed.records().iter().find(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.op==parent)).unwrap().seq;
        assert!(outcome_seq > final_policy);
        assert_eq!(
            resumed.replay,
            Replay::fold(resumed.records(), &Payloads::new(&fs, &layout())).unwrap()
        );
        drop(resumed);
        assert_published(&fs, parent, answer);
        let root = records_of(&fs);
        assert_eq!(
            closures(
                &root,
                SessionSeq {
                    session: child_id(),
                    seq: answer
                }
            )[0]
            .declined,
            decline
        );
    }
}

#[test]
fn pending_root_or_child_grants_block_every_new_policy_before_io() {
    for child in [false, true] {
        let fs = if child {
            child_grant().0
        } else {
            always_answered(Some(rule())).0
        };
        let mut resumed = recovered(
            &fs,
            &Rules {
                fail: true,
                ..Rules::default()
            },
        );
        assert_eq!(resumed.pending_grants.len(), 1);
        let original = fs.snapshot();
        fs.plan(0, Fault::Fail);
        assert!(matches!(
            resumed.publish_policy(candidate()),
            Err(PolicyPublicationError::PendingGrants)
        ));
        assert_eq!(fs.steps(), 0);
        assert_eq!(fs.snapshot(), original);
    }
}

#[test]
fn oversized_candidate_refuses_before_any_closure_copy_or_policy_write() {
    let (fs, _, _) = child_grant();
    let mut resumed = recovered(&fs, &Rules::default());
    let grant = resumed.grants[0];
    resumed
        .append(RecordBody::Policy(Policy {
            source: ConfigSource::AlwaysAnswer,
            from_answer: Some(grant.answer),
            declined: grant.declined,
            ..candidate()
        }))
        .unwrap();
    let mut policy = candidate();
    policy
        .protected_paths
        .push("x".repeat(MAX_POLICY_LIST_BYTES));
    let original = fs.snapshot();
    fs.plan(0, Fault::Fail);
    assert!(matches!(
        resumed.publish_policy(policy),
        Err(PolicyPublicationError::Write(WriteError::InvalidPolicy(_)))
    ));
    assert_eq!(fs.steps(), 0);
    assert_eq!(fs.snapshot(), original);
}

#[test]
fn reconciliation_still_blocks_a_child_after_its_grant_is_copied() {
    let (root, parent) = delegating();
    let mut child = root.child(parent);
    let answer = always_in_child(&mut child);
    let request = child.reserve(Purpose::Turn, "0.2");
    child.settle_request(request, 1, "0.02");
    let output = child.tool_uses(request, &["uncertain"]);
    let uncertain = child.call(output, 0, "uncertain", "shell");
    child.decide(uncertain, Decision::Allow, None);
    child.intent(uncertain, "shell", unsandboxed());
    let fs = crash_both(root, child);
    let mut resumed = recovered(&fs, &Rules::default());
    assert!(
        resumed
            .reconcile
            .iter()
            .any(|entry| entry.session == child_id() && entry.op == Some(uncertain))
    );
    resumed.publish_policy(candidate()).unwrap();
    assert!(resumed.replay.operations.tools[&parent].outcome.is_none());
    drop(resumed);
    let key = SessionSeq {
        session: child_id(),
        seq: answer,
    };
    assert_eq!(closures(&child_records_of(&fs), key).len(), 1);
    assert_eq!(delegate_outcomes(&fs, parent), []);
}

#[test]
fn every_publication_write_failure_and_crash_cut_completes_once_after_reopen() {
    for fault in [Fault::Fail, Fault::Stop] {
        for at in 0.. {
            let (fs, parent, answer) = child_grant();
            let mut resumed = recovered(&fs, &Rules::default());
            resumed.sync_pending().unwrap();
            fs.plan(at, fault);
            let result = resumed.publish_policy(candidate());
            let reached = fs.steps() > at;
            if result.is_err() {
                assert!(resumed.writer().damage().is_some() || !resumed.children.is_empty());
            }
            drop(resumed);
            for keep in [0, usize::MAX] {
                let crashed = fs.crash(keep);
                if visible_policies(&crashed, &layout())
                    .iter()
                    .any(|policy| policy.source == ConfigSource::Resume)
                {
                    let key = SessionSeq {
                        session: child_id(),
                        seq: answer,
                    };
                    assert!(
                        visible_policies(&crashed, &child_layout())
                            .iter()
                            .any(|policy| policy.from_answer == Some(key))
                    );
                }
                let mut again = recovered(&crashed, &Rules::default());
                again.publish_policy(candidate()).unwrap();
                again.sync_pending().unwrap();
                drop(again);
                assert_published(&crashed, parent, answer);
            }
            if !reached {
                break;
            }
        }
    }
}
