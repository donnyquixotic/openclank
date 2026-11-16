//! Parent settlement never consumes an internal check's independent ownership or uncertain effect.

use super::*;

struct NoEffects;

impl Inspector for NoEffects {
    fn inspect(&self, _: &str, _: &str) -> Inspected {
        panic!("Git recovery must not inspect an effect or start a process")
    }
}

impl Grants for NoEffects {
    fn store(&self, _: &Rule) -> std::io::Result<Stored> {
        panic!("internal Git queries cannot store a permission grant")
    }
}

fn resume_fixture(fs: &SimFs, layout: &Layout) -> ResumedSession {
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    resume(
        &effects,
        &Arc::new(Redactor::new()),
        layout,
        &NoEffects,
        &NoEffects,
    )
    .unwrap()
}

fn parent_not_started(fixture: &mut Fixture) {
    fixture.append(value(json!({"type":"tool_outcome", "op":fixture.parent,
        "status":"not_executed", "reason":"resumed", "error":null,"exit":null,"duration_ms":0,
        "result":"The requested fetch did not start.","capture":null,"touched":null,"process":null,"edit":null,"envelope":null})));
}

#[test]
fn query_verdict_remains_actionable_after_parent_settlement_and_repeated_resume() {
    let mut fixture = Fixture::new();
    let query = fixture.query();
    fixture.intent(query, false);
    fixture.started(query);
    let parent = fixture.parent;
    let (fs, layout) = fixture.install(false);
    let mut resumed = resume_fixture(&fs, &layout);
    assert_eq!(
        resumed.replay.operations.tools[&parent].state(),
        ToolState::Settled
    );
    assert_eq!(
        resumed.replay.operations.tools[&query].state(),
        ToolState::Uncertain
    );
    assert_eq!(resumed.reconcile.len(), 1);
    let entry = resumed.reconcile[0].clone();
    assert_eq!(entry.op, Some(query));
    assert_eq!(entry.kind, ReconcileKind::UncertainEffect);
    assert!(
        matches!(resumed.reconcile_details(&entry).unwrap().operation.call.origin, Origin::Engine(EngineOrigin { parent: original }) if original == parent)
    );
    resumed
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "checked externally",
                stop: None,
            },
        )
        .unwrap();
    assert_eq!(resumed.reconcile, []);
    resumed.sync_pending().unwrap();
    drop(resumed);
    let resumed = resume_fixture(&fs, &layout);
    assert_eq!(resumed.reconcile, []);
    assert_eq!(
        resumed.replay.operations.tools[&query]
            .outcome
            .as_ref()
            .unwrap()
            .status,
        ToolStatus::Reconciled
    );
    let replay = serde_json::to_string(&resumed.replay.conversation).unwrap();
    assert!(!replay.contains("Internal check"));
    drop(resumed);
    let records = opened(&fs, &layout).unwrap().records;
    assert_eq!(records.iter().filter(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.op == query)).count(), 1);
}

#[test]
fn unknown_query_ownership_requires_its_own_acknowledgement_after_parent_settles() {
    let mut fixture = Fixture::new();
    let query = fixture.query();
    fixture.intent(query, false);
    fixture.started(query);
    fixture.outcome(query, Ownership::Unknown);
    parent_not_started(&mut fixture);
    let (fs, layout) = fixture.install(false);
    let mut resumed = resume_fixture(&fs, &layout);
    assert_eq!(resumed.reconcile.len(), 1);
    let entry = resumed.reconcile[0].clone();
    assert_eq!(entry.op, Some(query));
    assert_eq!(entry.kind, ReconcileKind::Ownership);
    resumed
        .reconcile(&entry, Action::Acknowledge { note: "checked" })
        .unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    let resumed = resume_fixture(&fs, &layout);
    assert_eq!(resumed.reconcile, []);
    assert_eq!(
        resumed.replay.operations.tools[&query]
            .outcome
            .as_ref()
            .unwrap()
            .process
            .unwrap()
            .ownership,
        Ownership::Unknown
    );
    drop(resumed);
    let records = opened(&fs, &layout).unwrap().records;
    assert_eq!(records.iter().filter(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.op == query)).count(), 1);
    assert!(records.iter().any(|record| matches!(&record.body, RecordBody::Reconciled(reconciled) if reconciled.op == query && reconciled.verdict.is_none())));
}

#[test]
fn missing_original_argument_payload_does_not_hide_an_independent_query_verdict() {
    let mut fixture = Fixture::new();
    let output = fixture.output;
    let key = PayloadKey::try_from(format!("{}-block-0", output.0)).unwrap();
    let bytes = br#"{"operation":"fetch","remote":"origin"}"#;
    let reference = PayloadRef {
        payload: key.clone(),
        bytes: bytes.len() as u64,
        hash: ContentHash::of(bytes),
    };
    let RecordBody::ModelOutput(model) = fixture.body_mut(output) else {
        unreachable!()
    };
    let StoredBlock::ToolUse { args, .. } = &mut model.content[0] else {
        unreachable!()
    };
    *args = Spill::Spilled(reference);
    let query = fixture.query();
    fixture.intent(query, false);
    fixture.started(query);
    let (fs, layout) = fixture.install(false);
    assert!(!fs.snapshot().contains_key(&layout.payload(&key)));
    let mut resumed = resume_fixture(&fs, &layout);
    assert_eq!(resumed.replay.payloads_missing, [key.as_str()]);
    assert_eq!(resumed.reconcile[0].op, Some(query));
    let entry = resumed.reconcile[0].clone();
    resumed
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Done,
                note: "",
                stop: None,
            },
        )
        .unwrap();
    assert_eq!(resumed.reconcile, []);
    assert!(
        serde_json::to_string(&resumed.replay.conversation)
            .unwrap()
            .contains("arguments unavailable after resume")
    );
}

#[test]
fn each_call_intent_and_outcome_crash_prefix_settles_without_replaying_queries() {
    for cut in 0..4 {
        let mut fixture = Fixture::new();
        let parent = fixture.parent;
        let query = fixture.query();
        if cut > 0 {
            fixture.intent(query, false);
        }
        if cut > 1 {
            fixture.started(query);
        }
        if cut > 2 {
            fixture.outcome(query, Ownership::Known);
        }
        let (fs, layout) = fixture.install(false);
        let resumed = resume_fixture(&fs, &layout);
        let state = resumed.replay.operations.tools[&query].state();
        assert_eq!(
            state,
            if cut == 1 || cut == 2 {
                ToolState::Uncertain
            } else {
                ToolState::Settled
            }
        );
        drop(resumed);
        let records = opened(&fs, &layout).unwrap().records;
        assert_eq!(records.iter().filter(|record| matches!(&record.body, RecordBody::ToolCall(call) if call.origin == Origin::Engine(EngineOrigin { parent }))).count(), 1);
        assert_eq!(records.iter().filter(|record| matches!(&record.body, RecordBody::ProcessStarted(started) if started.op == query)).count(), usize::from(cut > 1));
    }
}

#[test]
fn completed_queries_supply_no_model_or_user_conversation_items() {
    let mut fixture = Fixture::new();
    fixture.successful_query(false);
    fixture.successful_query(true);
    parent_not_started(&mut fixture);
    let (fs, layout) = fixture.install(false);
    let resumed = resume_fixture(&fs, &layout);
    let results: Vec<_> = resumed
        .replay
        .conversation
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            crate::provider::ContentBlock::ToolResult { tool_use_id, .. } => {
                Some(tool_use_id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(results, ["remote"]);
    let text = serde_json::to_string(&resumed.replay.conversation).unwrap();
    assert!(!text.contains("Internal check output"));
    assert!(!text.contains("you ran"));
}

#[test]
fn a_crash_after_the_query_verdict_finishes_only_the_missing_outcome() {
    let mut fixture = Fixture::new();
    let query = fixture.query();
    fixture.intent(query, false);
    fixture.started(query);
    parent_not_started(&mut fixture);
    fixture.append(RecordBody::Reconciled(Reconciled {
        op: query,
        verdict: Some(Verdict::Done),
        note: String::new(),
        ownership: OwnershipSettled::Resolved,
        stop: None,
    }));
    let (fs, layout) = fixture.install(false);
    for _ in 0..2 {
        let resumed = resume_fixture(&fs, &layout);
        assert_eq!(resumed.reconcile, []);
        assert_eq!(
            resumed.replay.operations.tools[&query]
                .outcome
                .as_ref()
                .unwrap()
                .status,
            ToolStatus::Reconciled
        );
    }
    let records = opened(&fs, &layout).unwrap().records;
    assert_eq!(records.iter().filter(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.op == query)).count(), 1);
}
