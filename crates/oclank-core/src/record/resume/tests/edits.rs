//! An edit or a write a crash cut: the recorded path compared with its
//! recorded states, and every prefix of an edit's admission settled once.

use super::*;

/// Finds `found` at the one path it is asked about, and logs that path.
struct At {
    found: Inspected,
    asked: Mutex<Vec<String>>,
}

impl At {
    fn new(found: Inspected) -> Self {
        Self {
            found,
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Inspector for At {
    fn inspect(&self, worktree: &str, path: &str) -> Inspected {
        assert_eq!(
            worktree, "/work/proj",
            "the owning Header, not the intent cwd"
        );
        self.asked.lock().unwrap().push(path.to_owned());
        self.found.clone()
    }
}

/// Fails the test if anything is inspected.
struct Untouched;

impl Inspector for Untouched {
    fn inspect(&self, _worktree: &str, path: &str) -> Inspected {
        panic!("{path} must not be inspected");
    }
}

fn file(contents: &[u8], mode: Mode) -> Inspected {
    Inspected::File {
        hash: ContentHash::of(contents),
        mode,
    }
}

fn after() -> AfterImage {
    AfterImage {
        hash: ContentHash::of(b"after"),
        mode: Some(Mode::Regular),
    }
}

/// An edit of `src/lib.rs`, read with mode `mode`, whose arguments name
/// another spelling, so a test sees which one is inspected.
fn existing(mode: Option<Mode>) -> ToolIntent {
    ToolIntent {
        preimage: Some(Some(Preimage {
            path: "src/lib.rs".to_owned(),
            hash: ContentHash::of(b"before"),
            mode,
        })),
        ..change("edit", Vec::new())
    }
}

/// A write creating `src/new/file.rs`, its directory missing.
fn created() -> ToolIntent {
    change("write", vec!["src/new/file.rs".to_owned()])
}

fn change(tool: &str, observed_absent: Vec<PathRef>) -> ToolIntent {
    ToolIntent {
        op: Seq(0),
        tool: tool.to_owned(),
        args: Spill::Inline(serde_json::from_value(json!({"path": "link/lib.rs"})).unwrap()),
        intent_hash: hash(),
        cwd: "/work/proj".to_owned(),
        preimage: Some(None),
        after: Some(after()),
        observed_absent,
        sandbox: unsandboxed(),
        read_execution: None,
        env_policy: ContentHash::of(b"{}"),
        timeout_ms: 30_000,
        policy: Seq(2),
        child: Some(None),
        child_budget_usd: Some(None),
    }
}

/// Resumes a session whose one call recorded `intent` and no outcome, and
/// returns the outcome resume wrote.
fn settled(intent: ToolIntent, inspector: &dyn Inspector) -> ToolOutcome {
    let mut b = Builder::new(PermissionMode::AutoEdit);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["call_1"]);
    let op = b.call(output, 0, "call_1", &intent.tool);
    b.decide(op, Decision::Allow, None);
    b.append(RecordBody::ToolIntent(ToolIntent { op, ..intent }));
    let fs = b.crash();
    let from = last_seq(&fs);
    let resumed = try_resume_with(&fs, inspector).unwrap();
    assert_eq!(resumed.reconcile, [], "an edit is confined by its tool");
    drop(resumed);
    let written = written_after(&fs, from);
    let [outcome] = outcomes(&written)[..] else {
        panic!("expected one outcome, got {written:?}");
    };
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::Interrupted, Some(DenyReason::Resumed))
    );
    assert_eq!((outcome.process, outcome.edit), (None, None));
    outcome.clone()
}

fn found(outcome: &ToolOutcome) -> &str {
    let Spill::Inline(result) = &outcome.result else {
        panic!("the result spilled");
    };
    result
        .strip_prefix("Interrupted by a crash and not run again.\n")
        .unwrap()
}

#[test]
fn an_edit_at_its_intended_result_is_applied_with_its_recorded_states() {
    let at = At::new(file(b"after", Mode::Regular));
    let outcome = settled(
        ToolIntent {
            cwd: "/different/intent-cwd".into(),
            ..existing(Some(Mode::Executable))
        },
        &at,
    );
    assert_eq!(at.asked(), ["src/lib.rs"], "the stored spelling, not args");
    assert_eq!(
        found(&outcome),
        "src/lib.rs holds the intended result, so the change was applied."
    );
    assert_eq!(
        outcome.touched,
        Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(ContentHash::of(b"before")),
            after: Some(ContentHash::of(b"after")),
            mode_before: Some(Mode::Executable),
            mode_after: Some(Mode::Regular),
        }])
    );
}

#[test]
fn an_edit_still_at_its_preimage_was_not_applied() {
    let outcome = settled(
        existing(Some(Mode::Regular)),
        &At::new(file(b"before", Mode::Regular)),
    );
    assert_eq!(
        found(&outcome),
        "src/lib.rs still holds its previous contents, so the change was not applied."
    );
    assert_eq!(outcome.touched, None);
}

#[test]
fn a_creation_is_compared_at_its_one_absent_path() {
    let at = At::new(file(b"after", Mode::Regular));
    let outcome = settled(created(), &at);
    assert_eq!(at.asked(), ["src/new/file.rs"]);
    assert_eq!(
        outcome.touched,
        Some(vec![Touched {
            path: "src/new/file.rs".to_owned(),
            before: None,
            after: Some(ContentHash::of(b"after")),
            mode_before: None,
            mode_after: Some(Mode::Regular),
        }]),
        "undo deletes a file the crash left created"
    );
    let outcome = settled(created(), &At::new(Inspected::Absent));
    assert_eq!(
        found(&outcome),
        "src/new/file.rs does not exist, so it was not created."
    );
    assert_eq!(outcome.touched, None);
}

#[test]
fn any_other_state_is_described_and_carries_no_change() {
    let other = ContentHash::of(b"other");
    let cases = [
        (
            existing(Some(Mode::Regular)),
            file(b"other", Mode::Regular),
            format!(
                "src/lib.rs holds a file with mode 100644 and contents hashing to {}",
                other.as_str()
            ),
        ),
        (
            existing(Some(Mode::Regular)),
            file(b"after", Mode::Executable),
            format!(
                "src/lib.rs holds a file with mode 100755 and contents hashing to {}",
                ContentHash::of(b"after").as_str()
            ),
        ),
        (
            existing(Some(Mode::Regular)),
            Inspected::Absent,
            "src/lib.rs does not exist".to_owned(),
        ),
        (
            created(),
            file(b"before", Mode::Regular),
            format!(
                "src/new/file.rs holds a file with mode 100644 and contents hashing to {}",
                ContentHash::of(b"before").as_str()
            ),
        ),
    ];
    for (intent, inspected, described) in cases {
        let outcome = settled(intent, &At::new(inspected));
        assert_eq!(
            found(&outcome),
            format!(
                "{described}; this is neither the recorded state before the change nor the intended result, so undo is unavailable for it."
            )
        );
        assert_eq!(outcome.touched, None);
    }
}

#[test]
fn a_failed_inspection_concludes_nothing() {
    let outcome = settled(
        existing(Some(Mode::Regular)),
        &At::new(Inspected::Unavailable("a link is on the way".to_owned())),
    );
    assert_eq!(
        found(&outcome),
        "src/lib.rs could not be inspected: a link is on the way; whether the change was applied is unknown, so undo is unavailable for it."
    );
    assert_eq!(outcome.touched, None);
}

#[test]
fn a_state_the_intent_did_not_record_is_never_guessed() {
    let unrecorded =
        "; the intent does not record the state to compare it with, so undo is unavailable for it.";
    let outcome = settled(existing(None), &At::new(file(b"after", Mode::Regular)));
    assert_eq!(
        found(&outcome),
        format!(
            "src/lib.rs holds a file with mode 100644 and contents hashing to {}{unrecorded}",
            ContentHash::of(b"after").as_str()
        ),
        "an older intent without its preimage mode"
    );
    assert_eq!(outcome.touched, None);
    let intent = ToolIntent {
        after: None,
        ..existing(Some(Mode::Regular))
    };
    let outcome = settled(intent, &At::new(file(b"before", Mode::Regular)));
    assert!(found(&outcome).ends_with(unrecorded));
    assert_eq!(outcome.touched, None);
}

#[test]
fn an_intent_without_a_path_to_compare_is_not_inspected() {
    let missing = ToolIntent {
        preimage: None,
        ..existing(Some(Mode::Regular))
    };
    let two = change("write", vec!["a".to_owned(), "b".to_owned()]);
    for intent in [missing, change("write", Vec::new()), two] {
        let outcome = settled(intent, &Untouched);
        assert_eq!(
            found(&outcome),
            "The intent records no path to compare, so nothing was inspected and undo is unavailable for it."
        );
        assert_eq!(outcome.touched, None);
    }
}

/// The records of one auto-edit or approved edit, in order, as admission
/// writes them.
fn admission(op: Seq, ask: bool) -> Vec<RecordBody> {
    let (decision, reason) = if ask {
        (Decision::Ask, "Edit-class tool asks.")
    } else {
        (Decision::Allow, "Edit-class tool allowed.")
    };
    let mut bodies = vec![RecordBody::PermissionDecided(PermissionDecided {
        op,
        decision,
        rule: Some(None),
        reason: reason.to_owned(),
        deny_reason: Some(None),
        policy: Seq(2),
        live_policy: SessionSeq {
            session: session_id(),
            seq: Seq(2),
        },
    })];
    if ask {
        bodies.push(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash(),
            display: "edit src/lib.rs".to_owned(),
            for_session: None,
        }));
        bodies.push(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash(),
            answer: Answer::Yes,
            rule: None,
        }));
    }
    bodies.push(RecordBody::ToolIntent(ToolIntent {
        op,
        ..existing(Some(Mode::Regular))
    }));
    bodies.push(RecordBody::ToolOutcome(ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 4,
        result: Spill::Inline("Applied edit to src/lib.rs.".to_owned()),
        capture: None,
        touched: Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(ContentHash::of(b"before")),
            after: Some(ContentHash::of(b"after")),
            mode_before: Some(Mode::Regular),
            mode_after: Some(Mode::Regular),
        }]),
        process: None,
        edit: Some(EditOutcome {
            class: EditClass::Applied,
        }),
        envelope: None,
    }));
    bodies
}

#[test]
fn every_prefix_of_an_edit_admission_settles_once_without_rerunning() {
    for ask in [false, true] {
        let mut kept = 0;
        loop {
            let mut b = Builder::new(PermissionMode::Ask);
            let request = b.reserve(Purpose::Turn, "0.1");
            b.settle_request(request, 1, "0.01");
            let output = b.tool_uses(request, &["call_1"]);
            let op = b.call(output, 0, "call_1", "edit");
            let bodies = admission(op, ask);
            let total = bodies.len();
            let prefix: Vec<RecordBody> = bodies.into_iter().take(kept).collect();
            let last = prefix.last().cloned();
            for body in prefix {
                b.append(body);
            }
            let fs = b.crash();
            let from = last_seq(&fs);
            let at = At::new(file(b"after", Mode::Regular));
            let resumed = try_resume_with(&fs, &at).unwrap();
            assert_eq!(resumed.reconcile, []);
            every_tool_use_is_answered(&resumed.replay);
            drop(resumed);
            let written = written_after(&fs, from);
            let expected = match last {
                None | Some(RecordBody::PermissionDecided(_) | RecordBody::ApprovalAnswered(_)) => {
                    Some((ToolStatus::NotExecuted, Some(DenyReason::Resumed)))
                }
                Some(RecordBody::ApprovalRequested(_)) => {
                    Some((ToolStatus::NotExecuted, Some(DenyReason::Expired)))
                }
                Some(RecordBody::ToolIntent(_)) => {
                    Some((ToolStatus::Interrupted, Some(DenyReason::Resumed)))
                }
                Some(_) => None,
            };
            let settled: Vec<_> = outcomes(&written)
                .iter()
                .map(|outcome| (outcome.status, outcome.reason))
                .collect();
            assert_eq!(settled, Vec::from_iter(expected), "ask {ask}, {kept} kept");
            let inspected = matches!(last, Some(RecordBody::ToolIntent(_)));
            assert_eq!(at.asked().len(), usize::from(inspected));
            if kept == total {
                break;
            }
            kept += 1;
        }
    }
}

#[test]
fn third_answer_crash_prefixes_recover_conservatively() {
    for kept in 0..=2 {
        let mut b = Builder::new(PermissionMode::Ask);
        b.turn(1);
        let request = b.reserve(Purpose::Turn, "0.1");
        b.settle_request(request, 1, "0.01");
        let output = b.tool_uses(request, &["call_1"]);
        let op = b.call(output, 0, "call_1", "edit");
        b.decide(op, Decision::Ask, None);
        b.prompt(op);
        b.answer(op, Answer::Yes);
        if kept >= 1 {
            b.append(RecordBody::Command(Command {
                name: "permissions".to_owned(),
                args: "auto-edit".to_owned(),
                source: InputSource::Tui,
            }));
        }
        if kept >= 2 {
            b.append(RecordBody::Policy(Policy {
                mode: PermissionMode::AutoEdit,
                lowered_from: None,
                rules: Vec::new(),
                deny_rules: Vec::new(),
                protected_paths: vec![".env".to_owned()],
                secret_exclusions: None,
                sandbox: sandbox(true),
                no_sandbox_flag: true,
                source: ConfigSource::Command,
                from_answer: None,
                declined: None,
            }));
        }
        let fs = b.crash();
        let from = last_seq(&fs);
        let resumed = try_resume_with(&fs, &Untouched).unwrap();
        let mode = resumed
            .replay
            .policy
            .as_ref()
            .map(|(_, policy)| policy.mode);
        let expected = if kept == 2 {
            PermissionMode::AutoEdit
        } else {
            PermissionMode::Ask
        };
        assert_eq!(mode, Some(expected), "{kept} records after the yes kept");
        drop(resumed);
        let written = written_after(&fs, from);
        assert!(
            !written
                .iter()
                .any(|body| matches!(body, RecordBody::Policy(_))),
            "resume reconstructs no grant"
        );
        let settled: Vec<_> = outcomes(&written)
            .iter()
            .map(|outcome| (outcome.op, outcome.status, outcome.reason))
            .collect();
        assert_eq!(
            settled,
            [(op, ToolStatus::NotExecuted, Some(DenyReason::Resumed))],
            "the approved edit is never rerun"
        );
    }
}

#[test]
fn resume_keeps_the_baselines_of_intents_and_removes_the_rest() {
    let mut b = Builder::new(PermissionMode::AutoEdit);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["call_1"]);
    let op = b.call(output, 0, "call_1", "edit");
    b.decide(op, Decision::Allow, None);
    let intent = b.append(RecordBody::ToolIntent(ToolIntent {
        op,
        ..existing(Some(Mode::Regular))
    }));
    let fs = b.crash();
    let payload = |seq: u64| layout().payload(&PayloadKey::baseline(Seq(seq)));
    let owned = payload(intent.0);
    // A baseline published before a crash cut its intent.
    let orphan = payload(intent.0 + 1);
    fs.put_dir(&layout().payloads());
    for path in [&owned, &orphan] {
        fs.put(path, b"before");
    }
    drop(try_resume_with(&fs, &At::new(file(b"before", Mode::Regular))).unwrap());
    let files = fs.snapshot();
    assert!(files.contains_key(&owned), "the intent's baseline is kept");
    assert!(
        !files.contains_key(&orphan),
        "a baseline without its intent is removed"
    );
}
