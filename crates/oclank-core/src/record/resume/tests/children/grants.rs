use super::*;

fn resume_with(fs: &SimFs, rules: &Rules) -> ResumedSession {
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

pub(super) fn rewrite_first_header(fs: &SimFs, child: &Layout, change: impl FnOnce(&mut Header)) {
    let bytes = fs.read(&child.segment(1)).unwrap();
    let mut records: Vec<Record> = String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let RecordBody::Header(header) = &mut records[0].body else {
        unreachable!();
    };
    change(header);
    let mut bytes = Vec::new();
    for record in records {
        bytes.extend(serde_json::to_vec(&record).unwrap());
        bytes.push(b'\n');
    }
    fs.put(&child.segment(1), &bytes);
}

#[test]
fn a_foreign_child_grant_stays_pending_before_proposal_validation_and_on_retry() {
    for include_rule in [false, true] {
        for rotated in [false, true] {
            let (root, op) = delegating();
            let mut child = root.child(op);
            let answer = always_in_child_with_rule(&mut child, include_rule.then(rule));
            if rotated {
                child.writer.rotate().unwrap();
            }
            let fs = crash_both(root, child);
            rewrite_first_header(&fs, &child_layout(), |header| {
                header.repository = "/other/repository".into();
            });
            let rules = Rules {
                decline: Some(GrantDecline::Credential),
                ..Rules::default()
            };
            for _ in 0..2 {
                let resumed = resume_with(&fs, &rules);
                assert_eq!(resumed.grants, []);
                assert_eq!(resumed.pending_grants.len(), 1);
                assert_eq!(
                    resumed.pending_grants[0].answer,
                    SessionSeq {
                        session: child_id(),
                        seq: answer
                    }
                );
                assert_eq!(
                    resumed.pending_grants[0].error.kind(),
                    io::ErrorKind::PermissionDenied
                );
                drop(resumed);
                assert_eq!(*rules.calls.lock().unwrap(), 0);
                assert_eq!(*rules.stored.lock().unwrap(), []);
                assert_eq!(delegate_outcomes(&fs, op), []);
                assert_eq!(child_copies(&child_records_of(&fs)), []);
            }
        }
    }
}

#[test]
fn a_sibling_worktree_can_store_a_grant_in_the_shared_repository() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    always_in_child(&mut child);
    let fs = crash_both(root, child);
    rewrite_first_header(&fs, &child_layout(), |header| {
        header.worktree = "/work/branch".into();
    });
    let rules = Rules::default();
    let resumed = resume_with(&fs, &rules);
    assert_eq!(resumed.grants.len(), 1);
    assert_eq!(resumed.pending_grants.len(), 0);
    assert_eq!(*rules.stored.lock().unwrap(), [rule()]);
}

#[test]
fn an_existing_closure_for_a_foreign_child_is_copied_without_a_grant_store() {
    let (mut root, op) = delegating();
    let mut child = root.child(op);
    let answer = always_in_child(&mut child);
    root.append(closure(answer, None, vec![rule()]));
    let fs = crash_both(root, child);
    rewrite_first_header(&fs, &child_layout(), |header| {
        header.repository = "/other/repository".into();
    });
    let rules = Rules {
        fail: true,
        ..Rules::default()
    };
    let resumed = resume_with(&fs, &rules);
    assert_eq!(resumed.grants, []);
    assert_eq!(resumed.pending_grants.len(), 0);
    drop(resumed);
    assert_eq!(*rules.calls.lock().unwrap(), 0);
    assert_eq!(child_copies(&child_records_of(&fs)).len(), 1);
    assert_eq!(delegate_outcomes(&fs, op).len(), 1);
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
