//! Strict origin decoding and original record relationships precede all opening mutations.

use serde::Deserialize;

use super::*;

#[test]
fn git_query_origins_round_trip_and_mixed_or_positional_shapes_refuse() {
    for origin in [
        json!("user"),
        json!({"output":5,"index":0}),
        json!({"engine":{"parent":7}}),
    ] {
        let decoded: Origin = serde_json::from_value(origin.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), origin);
    }
    for origin in [
        json!({"engine":{"parent":7}, "output":5, "index":0}),
        json!({"engine":{"parent":7}, "user":null}),
        json!({"engine":{"parent":7,"session":"another-session"}}),
        json!({"engine":{"parent":0}}),
        json!({"engine":{"parent":-1}}),
        json!({"engine":{"parent":1.5}}),
        json!({"engine":{"parent":"7"}}),
        json!({"engine":{}}),
        json!({"engine":[7]}),
        json!([5, 0]),
        json!({"user":null}),
    ] {
        assert!(
            serde_json::from_value::<Origin>(origin.clone()).is_err(),
            "{origin}"
        );
    }
    assert!(
        serde_json::from_str::<Origin>(r#"{"engine":{"parent":7},"engine":{"parent":8}}"#).is_err()
    );
}

#[test]
fn every_query_phase_preserves_its_independent_record_identity() {
    let mut fixture = Fixture::new();
    let first = fixture.successful_query(false);
    let second = fixture.successful_query(true);
    fixture.approve();
    let third = fixture.successful_query(false);
    let fourth = fixture.successful_query(true);
    let parent = fixture.parent;
    let (fs, layout) = fixture.install(false);
    let opened = opened(&fs, &layout).unwrap();
    let replay = Replay::fold(&opened.records, &opened.writer.payloads()).unwrap();
    assert_eq!(replay.operations.tools.len(), 5);
    for op in [first, second, third, fourth] {
        let operation = &replay.operations.tools[&op];
        assert_eq!(
            operation.call.origin,
            Origin::Engine(EngineOrigin { parent })
        );
        assert_eq!(operation.state(), ToolState::Settled);
        assert!(!operation.is_confined());
        assert!(operation.outcome.as_ref().unwrap().capture.is_none());
    }
}

#[test]
fn orphan_wrong_or_settled_parents_and_bad_openings_refuse_before_repair_or_gc() {
    for change in 0..7 {
        let mut fixture = Fixture::new();
        if change == 6 {
            fixture.append(value(json!({"type":"tool_outcome", "op":fixture.parent,
                "status":"not_executed", "reason":"resumed", "error":null,"exit":null,"duration_ms":0,
                "result":"The requested fetch did not start.","capture":null,"touched":null,"process":null,"edit":null,"envelope":null})));
        }
        let query = fixture.query();
        let query_record = fixture
            .records
            .iter()
            .position(|record| record.seq == query)
            .unwrap();
        let parent_record = fixture
            .records
            .iter()
            .position(|record| record.seq == fixture.parent)
            .unwrap();
        match change {
            0 => {
                let RecordBody::ToolCall(call) = &mut fixture.records[query_record].body else {
                    unreachable!()
                };
                call.origin = Origin::Engine(EngineOrigin { parent: Seq(999) });
            }
            1 => {
                let RecordBody::ToolCall(call) = &mut fixture.records[parent_record].body else {
                    unreachable!()
                };
                call.origin = Origin::User;
            }
            2 => {
                let RecordBody::ToolCall(call) = &mut fixture.records[parent_record].body else {
                    unreachable!()
                };
                call.tool = "shell".into();
            }
            3 => {
                let RecordBody::ToolCall(call) = &mut fixture.records[query_record].body else {
                    unreachable!()
                };
                call.call_id = "fabricated-model-id".into();
            }
            4 => {
                let RecordBody::ToolCall(call) = &mut fixture.records[query_record].body else {
                    unreachable!()
                };
                call.op = Seq(123);
            }
            5 => {
                let RecordBody::ModelOutput(output) = fixture.body_mut(fixture.output) else {
                    unreachable!()
                };
                let StoredBlock::ToolUse {
                    args: Spill::Inline(args),
                    ..
                } = &mut output.content[0]
                else {
                    unreachable!()
                };
                args.insert("operation".into(), json!("status"));
            }
            6 => {}
            _ => unreachable!(),
        }
        let expected = match change {
            0 | 3 | 4 => GitQueryIdentityError::Opening,
            6 => GitQueryIdentityError::Order,
            _ => GitQueryIdentityError::Parent,
        };
        assert_refused(fixture, expected);
    }
}

#[test]
fn query_order_and_approval_cannot_be_replaced_by_another_successful_process() {
    let mut fixture = Fixture::new();
    fixture.successful_query(true);
    assert_refused(fixture, GitQueryIdentityError::Intent);
    let mut fixture = Fixture::new();
    fixture.successful_query(false);
    fixture.successful_query(false);
    assert_refused(fixture, GitQueryIdentityError::Intent);
    let mut fixture = Fixture::new();
    fixture.query();
    fixture.query();
    assert_refused(fixture, GitQueryIdentityError::Order);
    let mut fixture = Fixture::new();
    fixture.successful_query(false);
    fixture.successful_query(true);
    fixture.query();
    assert_refused(fixture, GitQueryIdentityError::Order);
    let mut fixture = Fixture::new();
    fixture.successful_query(false);
    fixture.successful_query(true);
    fixture.approve();
    fixture.successful_query(false);
    fixture.successful_query(true);
    fixture.query();
    assert_refused(fixture, GitQueryIdentityError::Order);
}

#[test]
fn a_recorded_read_only_snapshot_or_current_policy_precludes_a_query() {
    for snapshot in [false, true] {
        let mut fixture = Fixture::new();
        if snapshot {
            let RecordBody::Policy(policy) = fixture.body_mut(Seq(2)) else {
                unreachable!()
            };
            policy.mode = PermissionMode::ReadOnly;
        } else {
            fixture.append(RecordBody::Policy(crate::permissions::builtin_policy(
                PermissionMode::ReadOnly,
                SandboxState {
                    available: false,
                    kind: SandboxKind::None,
                    reason: None,
                },
            )));
        }
        fixture.query();
        assert_refused(
            fixture,
            if snapshot {
                GitQueryIdentityError::Parent
            } else {
                GitQueryIdentityError::Order
            },
        );
    }
}

#[test]
fn altered_native_bindings_or_capture_claims_refuse_before_mutation() {
    for change in 0..7 {
        let mut fixture = Fixture::new();
        let op = fixture.query();
        let intent_seq = fixture.intent(op, false);
        fixture.started(op);
        fixture.outcome(op, Ownership::Known);
        let RecordBody::ToolIntent(intent) = fixture.body_mut(intent_seq) else {
            unreachable!()
        };
        match change {
            0 => intent.timeout_ms = 9_999,
            1 => intent.sandbox.network = false,
            2 => intent.cwd = "/other".into(),
            3 => {
                let Spill::Inline(args) = &mut intent.args else {
                    unreachable!()
                };
                args["argv"][4] = json!("--git-dir=/other");
            }
            4 => intent.policy = Seq(1),
            5 => intent.child = Some(Some(SessionId::generate())),
            6 => {
                let RecordBody::ToolOutcome(outcome) =
                    &mut fixture.records.last_mut().unwrap().body
                else {
                    unreachable!()
                };
                let stream = CaptureStream {
                    state: CaptureState::Complete,
                    bytes_total: 0,
                    bytes_retained: 0,
                };
                outcome.capture = Some(Capture {
                    stdout: stream,
                    stderr: stream,
                });
            }
            _ => unreachable!(),
        }
        fixture.rehash(intent_seq);
        assert_refused(
            fixture,
            if change == 6 {
                GitQueryIdentityError::Outcome
            } else {
                GitQueryIdentityError::Intent
            },
        );
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyOrigin {
    User,
    #[serde(untagged)]
    Model {
        #[serde(rename = "output")]
        _output: Seq,
        #[serde(rename = "index")]
        _index: u32,
    },
}

#[test]
fn engine_parents_and_absent_offering_cannot_authorize_an_internal_query() {
    let mut fixture = Fixture::new();
    let first = fixture.query();
    let second = fixture.query();
    let RecordBody::ToolCall(call) = fixture.body_mut(second) else {
        unreachable!()
    };
    call.origin = Origin::Engine(EngineOrigin { parent: first });
    assert_refused(fixture, GitQueryIdentityError::Parent);
    let mut fixture = Fixture::new();
    fixture.query();
    let RecordBody::TurnStarted(turn) = fixture.body_mut(Seq(3)) else {
        unreachable!()
    };
    turn.tools = None;
    assert_refused(fixture, GitQueryIdentityError::Parent);
}

#[test]
fn invalid_query_parent_refuses_before_rotation_completion() {
    let mut fixture = Fixture::new();
    fixture.query();
    let (fs, layout) = fixture.install(false);
    let mut writer = opened(&fs, &layout).unwrap().writer;
    writer.rotate().unwrap();
    drop(writer);
    fs.remove(&layout.segment(2)).unwrap();
    let mut bytes = Vec::new();
    for line in fs.snapshot()[&layout.segment(1)]
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let mut record: Record = serde_json::from_slice(line).unwrap();
        if let RecordBody::ToolCall(call) = &mut record.body
            && matches!(call.origin, Origin::Engine(_))
        {
            call.origin = Origin::Engine(EngineOrigin { parent: Seq(999) });
        }
        bytes.extend(serde_json::to_vec(&record).unwrap());
        bytes.push(b'\n');
    }
    fs.put(&layout.segment(1), &bytes);
    let before = snapshot(&fs, &layout);
    assert!(matches!(
        opened(&fs, &layout),
        Err(OpenError::InconsistentGitQuery { .. })
    ));
    assert_eq!(snapshot(&fs, &layout), before);
    assert!(!fs.snapshot().contains_key(&layout.segment(2)));
}

#[test]
fn closing_queries_cannot_change_the_executable_environment_or_original_words() {
    for change in 0..3 {
        let mut fixture = Fixture::new();
        fixture.successful_query(false);
        fixture.successful_query(true);
        fixture.approve();
        let query = fixture.query();
        let seq = fixture.intent(query, false);
        let RecordBody::ToolIntent(intent) = fixture.body_mut(seq) else {
            unreachable!()
        };
        match change {
            0 => {
                let Spill::Inline(args) = &mut intent.args else {
                    unreachable!()
                };
                args["lookup"] = json!("/another/git");
            }
            1 => intent.env_policy = ContentHash::of(b"another environment"),
            2 => {
                let Spill::Inline(args) = &mut intent.args else {
                    unreachable!()
                };
                args["argv"][7] = json!("--global");
            }
            _ => unreachable!(),
        }
        fixture.rehash(seq);
        assert_refused(fixture, GitQueryIdentityError::Intent);
    }
}

#[test]
fn old_origin_decoder_refuses_before_a_mutating_open() {
    let mut fixture = Fixture::new();
    let query = fixture.query();
    let (fs, layout) = fixture.install(true);
    let before = snapshot(&fs, &layout);
    let mut rejected = None;
    for line in fs.snapshot()[&layout.segment(1)]
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
    {
        let value: serde_json::Value = serde_json::from_slice(line).unwrap();
        if value["type"] == "tool_call"
            && serde_json::from_value::<LegacyOrigin>(value["origin"].clone()).is_err()
        {
            rejected = value["op"].as_u64();
            break;
        }
    }
    assert_eq!(rejected, Some(query.0));
    assert_eq!(snapshot(&fs, &layout), before);
    assert!(opened(&fs, &layout).is_ok());
    assert_ne!(snapshot(&fs, &layout), before);
}

#[test]
fn a_wrong_intent_hash_or_query_permission_record_refuses_before_mutation() {
    let mut fixture = Fixture::new();
    let query = fixture.query();
    let seq = fixture.intent(query, false);
    let RecordBody::ToolIntent(intent) = fixture.body_mut(seq) else {
        unreachable!()
    };
    intent.intent_hash = hash();
    assert_refused(fixture, GitQueryIdentityError::Intent);
    let mut fixture = Fixture::new();
    let query = fixture.query();
    fixture.append(value(
        json!({"type":"permission_decided", "op":query, "decision":"allow", "rule":null,
        "reason":"not allowed on engine queries", "deny_reason":null, "policy":2,
        "live_policy":{"session":SessionId::generate(), "seq":2}}),
    ));
    assert_refused(fixture, GitQueryIdentityError::Order);
}

#[test]
fn every_started_query_failure_keeps_ownership_evidence_or_refuses_before_mutation() {
    for status in [
        ToolStatus::Error,
        ToolStatus::Timeout,
        ToolStatus::Cancelled,
    ] {
        for has_process in [false, true] {
            let mut fixture = Fixture::new();
            let query = fixture.query();
            fixture.intent(query, false);
            fixture.started(query);
            fixture.outcome(query, Ownership::Unknown);
            let RecordBody::ToolOutcome(outcome) = &mut fixture.records.last_mut().unwrap().body
            else {
                unreachable!()
            };
            outcome.status = status;
            outcome.exit = None;
            if has_process {
                let (fs, layout) = fixture.install(false);
                let opened = opened(&fs, &layout).unwrap();
                let replay = Replay::fold(&opened.records, &opened.writer.payloads()).unwrap();
                assert_eq!(
                    replay.operations.tools[&query].state(),
                    ToolState::OwnershipUnknown
                );
            } else {
                outcome.process = None;
                assert_refused(fixture, GitQueryIdentityError::Outcome);
            }
        }
    }
}

#[test]
fn a_read_only_policy_between_query_call_and_intent_refuses_before_mutation() {
    for mode in [PermissionMode::ReadOnly, PermissionMode::AutoEdit] {
        let mut fixture = Fixture::new();
        let query = fixture.query();
        let policy = fixture.append(RecordBody::Policy(crate::permissions::builtin_policy(
            mode,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        )));
        let intent_seq = fixture.intent(query, false);
        let RecordBody::ToolIntent(intent) = fixture.body_mut(intent_seq) else {
            unreachable!()
        };
        intent.policy = policy;
        if mode == PermissionMode::ReadOnly {
            assert_refused(fixture, GitQueryIdentityError::Intent);
        } else {
            let (fs, layout) = fixture.install(false);
            let opened = opened(&fs, &layout).unwrap();
            let replay = Replay::fold(&opened.records, &opened.writer.payloads()).unwrap();
            assert_eq!(
                replay.operations.tools[&query].state(),
                ToolState::Uncertain
            );
        }
    }
}
