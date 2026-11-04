//! Original parent identity and the first resume permanently bound root evidence.

use super::*;
use crate::record::resume::read_proof as proof;

fn proves(fs: &SimFs, root: &[Record], child: &[Record], parent: Seq, op: Seq) -> bool {
    let layout = child_layout();
    let payloads = Payloads::new(fs, &layout);
    let found = Replay::fold(child, &payloads).unwrap();
    proof::child(
        child,
        &payloads,
        &found.operations,
        root,
        ParentRef {
            session: session_id(),
            op: parent,
        },
    )
    .contains(&op)
}

fn change_intent(root: &mut [Record], case: &str) {
    let RecordBody::ToolIntent(intent) = &mut root[9].body else {
        unreachable!()
    };
    match case {
        "wrong_intent_tool" => intent.tool = "shell".to_owned(),
        "wrong_child" => intent.child = Some(Some(session_id())),
        "budget_omission" => {
            intent.child_budget_usd = None;
            intent.args = Spill::Inline(JsonObject::new());
            intent.intent_hash = ContentHash::of(b"not checked");
            intent.cwd = "/not/revalidated".to_owned();
        }
        _ => unreachable!(),
    }
}

fn change_header(root: &mut [Record], case: &str, parent: Seq) {
    let RecordBody::Header(header) = &mut root[0].body else {
        unreachable!()
    };
    if case == "wrong_root" {
        header.session = child_id();
    } else {
        header.parent = Some(ParentRef {
            session: child_id(),
            op: parent,
        });
    }
}

#[test]
fn parent_binding_uses_all_original_openings_and_intents_without_revalidation() {
    for case in [
        "missing_call",
        "wrong_op",
        "wrong_call_tool",
        "duplicate_call",
        "late_call",
        "missing_intent",
        "wrong_intent_tool",
        "wrong_child",
        "duplicate_intent",
        "early_intent",
        "wrong_root",
        "parented_root",
        "wrong_parent",
        "budget_omission",
    ] {
        let (fs, parent, op) = prepared();
        let mut root = records_of(&fs);
        let mut child = child_records_of(&fs);
        let call = root[7].body.clone();
        let intent = root[9].body.clone();
        let absent = RecordBody::Title(Title {
            text: "absent".to_owned(),
        });
        match case {
            "missing_call" => root[7].body = absent,
            "wrong_op" => {
                let RecordBody::ToolCall(call) = &mut root[7].body else {
                    unreachable!()
                };
                call.op = Seq(9);
            }
            "wrong_call_tool" => {
                let RecordBody::ToolCall(call) = &mut root[7].body else {
                    unreachable!()
                };
                call.tool = "shell".to_owned();
            }
            "duplicate_call" | "late_call" => {
                if case == "late_call" {
                    root[7].body = absent;
                }
                root.push(Record {
                    seq: Seq(11),
                    body: call,
                    ..root[0].clone()
                });
                if case == "late_call" {
                    root[9].body = RecordBody::Title(Title {
                        text: "absent".to_owned(),
                    });
                    root.push(Record {
                        seq: Seq(12),
                        body: intent,
                        ..root[0].clone()
                    });
                }
            }
            "missing_intent" => root[9].body = absent,
            "wrong_intent_tool" | "wrong_child" | "budget_omission" => {
                change_intent(&mut root, case);
            }
            "duplicate_intent" => root.push(Record {
                seq: Seq(11),
                body: intent,
                ..root[0].clone()
            }),
            "early_intent" => {
                root[6].body = intent;
                root[9].body = absent;
            }
            "wrong_root" | "parented_root" => {
                change_header(&mut root, case, parent);
            }
            "wrong_parent" => {
                let RecordBody::Header(header) = &mut child[0].body else {
                    unreachable!()
                };
                header.parent = Some(ParentRef {
                    session: session_id(),
                    op: Seq(9),
                });
            }
            _ => unreachable!(),
        }
        assert_eq!(
            proves(&fs, &root, &child, parent, op),
            case == "budget_omission",
            "{case}"
        );
    }
}

fn resumed(from_seq: Seq) -> RecordBody {
    RecordBody::Resumed(Resumed {
        from_seq,
        repaired: false,
        reconcile: Vec::new(),
        queued_inputs: Vec::new(),
        payloads_missing: Vec::new(),
        omitted: None,
    })
}

#[test]
fn the_first_post_delegate_resume_ceiling_is_permanent_and_never_skipped() {
    for from in [0, 8, 9, 10, 11, 12, 99] {
        let (fs, parent, op) = prepared();
        let mut root = records_of(&fs);
        let child = child_records_of(&fs);
        root.push(Record {
            seq: Seq(11),
            body: resumed(Seq(from)),
            ..root[0].clone()
        });
        root.push(Record {
            seq: Seq(12),
            body: resumed(Seq(11)),
            ..root[0].clone()
        });
        assert_eq!(proves(&fs, &root, &child, parent, op), from == 10, "{from}");
    }
    let (fs, parent, op) = prepared();
    let mut root = records_of(&fs);
    let child = child_records_of(&fs);
    root[2].body = resumed(Seq(2));
    assert!(
        proves(&fs, &root, &child, parent, op),
        "pre-delegate markers do not cap this child"
    );
}

#[test]
fn a_later_root_policy_cannot_fill_missing_original_evidence_on_second_resume() {
    let (fs, parent, op) = prepared();
    let mut child = values(&fs, &child_layout());
    child[8]["live_policy"]["seq"] = json!(13);
    put(&fs, &child_layout(), &child);
    let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
    assert_eq!(resumed.reconcile[0].kind, ReconcileKind::UncertainEffect);
    assert_eq!(resumed.writer().next_seq(), Seq(13));
    let policy = resumed
        .session
        .records
        .iter()
        .find_map(|r| match &r.body {
            RecordBody::Policy(policy) => Some(policy.clone()),
            _ => None,
        })
        .unwrap();
    resumed
        .append(RecordBody::Policy(Policy {
            source: ConfigSource::Resume,
            ..policy
        }))
        .unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    uncertain(&fs, parent, op);
}
