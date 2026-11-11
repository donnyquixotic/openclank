use super::*;

#[test]
fn policy_change_refreshes_an_edit_before_deciding_and_preserves_the_turn_mode() {
    let trigger = Arc::new(Mutex::new(
        None::<(std_mpsc::Sender<Policy>, mpsc::Sender<Command>, Policy)>,
    ));
    let first = Arc::clone(&trigger);
    let deadlines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&deadlines);
    let writes = Arc::new(Writes::plain().preparing(move |call, stop| {
        seen.lock().unwrap().push(stop.deadline());
        if let Some((publish, sender, next)) = first.lock().unwrap().take() {
            publish.send(next).unwrap();
            sender
                .try_send(Command::Submit(submission("queued")))
                .unwrap();
            return (
                spellings(call.path()),
                Script::Failed(WriteFailure::Refused("stale failure".into())),
            );
        }
        (spellings(call.path()), Script::Ready(change()))
    }));
    let mut edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    let (sender, commands) = mpsc::channel(8);
    let mut next = (*edits.session.live.policy).clone();
    next.mode = PermissionMode::ReadOnly;
    *trigger.lock().unwrap() = Some((edits.publish.clone(), sender.clone(), next));
    edits.session.inbox = Some(commands);
    let (_, bodies) = edits.turn();
    drop(sender);
    let deadlines = deadlines.lock().unwrap();
    assert_eq!(deadlines.len(), 2);
    assert_eq!(deadlines[0], deadlines[1]);
    let records = op_records(&bodies, ops(&bodies)[0]);
    assert_eq!(decisions(&records).len(), 1);
    assert_eq!(intents(&records).len(), 1);
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
    assert_eq!(
        writes.log(),
        [
            "prepare src/lib.rs",
            "prepare src/lib.rs",
            "lock",
            "revalidate",
            "install",
            "unlock"
        ]
    );
}

#[test]
fn approval_keeps_the_prepared_target_and_stale_failure_has_one_decision() {
    use crate::frontend::PromptAnswer;
    for answer in [PromptAnswer::Yes, PromptAnswer::AllowEdits] {
        let writes = Arc::new(Writes::plain().revalidating(|_| {
            Err(WriteFailure::Edit {
                class: EditClass::Stale,
                message: "The approved target changed; read it again.".into(),
            })
        }));
        let edits = Edits::new(
            PermissionMode::Ask,
            vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
            Arc::clone(&writes),
        );
        let publish = edits.publish.clone();
        let next = (*edits.session.live.policy).clone();
        let (_, _, bodies) = edits.interactive(1, move |body, sender| {
            if let RecordBody::ApprovalRequested(prompt) = body {
                publish.send(next.clone()).unwrap();
                sender
                    .try_send(Command::Answer {
                        op: prompt.op,
                        answer,
                    })
                    .unwrap();
            }
        });
        let records = op_records(&bodies, ops(&bodies)[0]);
        assert_eq!(decisions(&records).len(), 1);
        assert_eq!(
            records
                .iter()
                .filter(|body| matches!(body, RecordBody::ApprovalRequested(_)))
                .count(),
            1
        );
        assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
        let outcome = outcome(&bodies, ops(&bodies)[0]);
        assert_eq!(outcome.status, ToolStatus::Error);
        assert_eq!(outcome.error.unwrap().class, ErrorClass::PreExecution);
        assert_eq!(
            writes.log(),
            ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
        );
    }
}
