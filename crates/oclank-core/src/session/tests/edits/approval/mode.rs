use super::*;

#[test]
fn allowing_edits_at_a_prompt_governs_the_rest_of_the_turn_and_later_turns() {
    let writes = Arc::new(Writes::plain());
    let edits = Edits::with_policy(
        Policy {
            mode: PermissionMode::Ask,
            lowered_from: Some(PermissionMode::AutoEdit),
            ..policy()
        },
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
            outputs(&[edit("g", "src/lib.rs")]),
            reply("done again"),
        ],
        Arc::clone(&writes),
    );
    let mut asked = false;
    let (fs, _, bodies) = edits.interactive(2, move |body, sender| match body {
        RecordBody::ApprovalRequested(requested) => {
            assert!(!asked, "only the first edit prompts");
            asked = true;
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::AllowEdits,
                })
                .unwrap();
        }
        RecordBody::TurnFinished(finished) if finished.turn == 1 => {
            sender
                .try_send(Command::Submit(submission("more")))
                .unwrap();
        }
        _ => {}
    });
    let ops = ops(&bodies);
    let first = op_records(&bodies, ops[0]);
    assert_eq!(answered(&first)[0].answer, Answer::Yes);
    let after_answer: Vec<&RecordBody> = bodies
        .iter()
        .skip_while(|body| !matches!(body, RecordBody::ApprovalAnswered(_)))
        .take(3)
        .collect();
    let [
        RecordBody::ApprovalAnswered(_),
        RecordBody::Command(command),
        RecordBody::Policy(relaxed),
    ] = &after_answer[..]
    else {
        panic!("expected the answer, the command and the policy: {after_answer:?}");
    };
    assert_eq!(
        (command.name.as_str(), command.args.as_str()),
        ("permissions", "auto-edit")
    );
    assert_eq!(
        (relaxed.mode, relaxed.source),
        (PermissionMode::AutoEdit, ConfigSource::Command)
    );
    assert_eq!(relaxed.lowered_from, None);
    let relaxed_seq = latest_policy(&fs);
    let second = op_records(&bodies, ops[1]);
    let decided = the_decision(&second);
    assert_eq!(
        (decided.decision, decided.reason.as_str()),
        (
            Decision::Allow,
            "Edit-class tool allowed by the mode chosen at a prompt this turn."
        )
    );
    assert_eq!(decided.policy, Seq(2), "still the turn's snapshot");
    assert_eq!(decided.live_policy.seq, relaxed_seq);
    assert_eq!(requested(&second), Vec::<&ApprovalRequested>::new());
    assert_eq!(outcome(&bodies, ops[1]).status, ToolStatus::Ok);
    let later = op_records(&bodies, ops[2]);
    let decided = the_decision(&later);
    assert_eq!(
        (decided.reason.as_str(), decided.policy),
        ("Edit-class tool allowed.", relaxed_seq),
        "the next turn's snapshot is the relaxed policy"
    );
}

#[test]
fn a_project_cap_keeps_later_edits_asking_after_an_unoffered_answer() {
    let writes = Arc::new(Writes::plain());
    let edits = Edits::with_mode_cap(
        Policy {
            mode: PermissionMode::Ask,
            ..policy()
        },
        PermissionMode::Ask,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
            outputs(&[edit("g", "src/lib.rs")]),
            reply("done again"),
        ],
        Arc::clone(&writes),
    );
    let mut asked = 0;
    let (_, _, bodies) = edits.interactive(2, move |body, sender| match body {
        RecordBody::ApprovalRequested(requested) => {
            asked += 1;
            if asked == 1 {
                sender
                    .try_send(Command::Answer {
                        op: requested.op,
                        answer: PromptAnswer::AllowEdits,
                    })
                    .unwrap();
            }
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
        RecordBody::TurnFinished(finished) if finished.turn == 1 => {
            sender
                .try_send(Command::Submit(submission("more")))
                .unwrap();
        }
        _ => {}
    });
    let calls = ops(&bodies);
    assert_eq!(calls.len(), 3);
    for op in calls {
        let records = op_records(&bodies, op);
        assert_eq!(requested(&records).len(), 1);
        assert_eq!(answered(&records)[0].answer, Answer::Yes);
        assert_eq!(outcome(&bodies, op).status, ToolStatus::Ok);
    }
    assert!(
        bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::Policy(policy) => Some(policy.mode),
                _ => None,
            })
            .all(|mode| mode == PermissionMode::Ask)
    );
    assert!(
        !bodies.iter().any(
            |body| matches!(body, RecordBody::Command(command) if command.name == "permissions")
        )
    );
}
