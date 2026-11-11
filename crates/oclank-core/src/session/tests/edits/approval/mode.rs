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

#[test]
fn a_source_cap_tightening_refuses_a_stale_allow_edits_answer() {
    use crate::frontend::PermissionEvent;
    use crate::session::reload::Reload;
    use crate::session::tests::reload::{Script as Sources, ready};

    let writes = Arc::new(Writes::plain());
    let mut edits = Edits::new(
        PermissionMode::Ask,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    );
    edits.session.reload = Some(Reload::new(Sources::new(vec![Ok(ready(
        (*edits.session.live.policy).clone(),
        PermissionMode::Ask,
    ))])));
    let (sender, commands) = mpsc::channel(8);
    let op = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&op);
    edits.session.events = Box::new(move |event| match event.kind {
        EventKind::Record(appended) => match appended.record.body {
            RecordBody::ApprovalRequested(prompt) => {
                *seen.lock().unwrap() = Some(prompt.op);
                sender.try_send(Command::ReloadPermissions).unwrap();
            }
            RecordBody::TurnFinished(_) => {
                sender.try_send(Command::Quit).unwrap();
            }
            _ => {}
        },
        EventKind::Permissions(PermissionEvent::Applied { max_mode, .. }) => {
            assert_eq!(max_mode, PermissionMode::Ask);
            let op = seen.lock().unwrap().unwrap();
            sender
                .try_send(Command::Answer {
                    op,
                    answer: PromptAnswer::AllowEdits,
                })
                .unwrap();
            sender
                .try_send(Command::Answer {
                    op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
        _ => {}
    });
    edits
        .session
        .submit("go".into(), InputSource::ExecArg)
        .unwrap();
    block_on(
        edits
            .session
            .run(commands, Ending::Interactive, CancellationToken::new()),
    )
    .unwrap();
    let bodies = bodies_of(&edits.fs);
    assert!(
        bodies
            .iter()
            .any(|b| matches!(b, RecordBody::Error(e) if e.class == "answer"))
    );
    assert_eq!(
        bodies
            .iter()
            .filter(|b| matches!(b, RecordBody::ApprovalAnswered(_)))
            .count(),
        1
    );
    assert!(
        bodies
            .iter()
            .filter_map(|b| match b {
                RecordBody::Policy(p) => Some(p.mode),
                _ => None,
            })
            .all(|m| m == PermissionMode::Ask)
    );
    assert_eq!(
        outcome(&bodies, op.lock().unwrap().unwrap()).status,
        ToolStatus::Ok
    );
}
