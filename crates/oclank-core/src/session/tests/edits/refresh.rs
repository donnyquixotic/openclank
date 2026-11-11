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

struct DropWrites {
    inner: Arc<Writes>,
    sender: mpsc::Sender<Command>,
}

struct Notify(mpsc::Sender<Command>);
impl Drop for Notify {
    fn drop(&mut self) {
        self.0.try_send(Command::Cancel).unwrap();
    }
}

struct DropChange {
    inner: Box<dyn PreparedChange>,
    _notify: Notify,
}

impl WriteBackend for DropWrites {
    fn implements(&self, tool: WriteTool) -> bool {
        self.inner.implements(tool)
    }
    fn prepare(
        &self,
        call: &WriteCall,
        restrictions: &FileRestrictions,
        stop: &Stop,
    ) -> PreparedWrite {
        let mut prepared = self.inner.prepare(call, restrictions, stop);
        if let Preparation::Ready(inner) = prepared.preparation {
            prepared.preparation = Preparation::Ready(Box::new(DropChange {
                inner,
                _notify: Notify(self.sender.clone()),
            }));
        }
        prepared
    }
    fn lock(&self, stop: &Stop) -> Result<WorktreeLock, LockFailure> {
        self.inner.lock(stop)
    }
}

impl PreparedChange for DropChange {
    fn change(&self) -> &Change {
        self.inner.change()
    }
    fn revalidate(&mut self, stop: &Stop) -> Result<Option<Vec<u8>>, WriteFailure> {
        self.inner.revalidate(stop)
    }
    fn install(self: Box<Self>, stop: &Stop) -> Result<String, InstallFailure> {
        self.inner.install(stop)
    }
}

#[test]
fn cancellation_during_stale_edit_drop_stops_without_refresh_or_decision() {
    let trigger = Arc::new(Mutex::new(None::<(std_mpsc::Sender<Policy>, Policy)>));
    let first = Arc::clone(&trigger);
    let (sender, commands) = mpsc::channel(8);
    let input = sender.clone();
    let writes = Arc::new(Writes::plain().preparing(move |call, _| {
        if let Some((publish, policy)) = first.lock().unwrap().take() {
            publish.send(policy).unwrap();
            input
                .try_send(Command::Submit(submission("queued")))
                .unwrap();
        }
        (spellings(call.path()), Script::Ready(change()))
    }));
    let mut edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")])],
        Arc::clone(&writes),
    );
    let mut next = (*edits.session.live.policy).clone();
    next.mode = PermissionMode::ReadOnly;
    *trigger.lock().unwrap() = Some((edits.publish.clone(), next));
    edits.session.writes = Some(Arc::new(DropWrites {
        inner: Arc::clone(&writes),
        sender,
    }));
    edits.session.inbox = Some(commands);
    let (_, bodies) = edits.turn();
    let records = op_records(&bodies, ops(&bodies)[0]);
    assert_eq!(decisions(&records), Vec::<&PermissionDecided>::new());
    assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
    assert_eq!(
        outcome(&bodies, ops(&bodies)[0]).status,
        ToolStatus::NotExecuted
    );
    assert_eq!(writes.log(), ["prepare src/lib.rs"]);
}

#[test]
fn source_cap_only_change_refreshes_before_the_first_edit_decision() {
    use super::super::reload::{Script as Sources, ready};
    use crate::frontend::PromptAnswer;
    use crate::session::reload::Reload;

    let trigger = Arc::new(Mutex::new(None::<mpsc::Sender<Command>>));
    let first = Arc::clone(&trigger);
    let deadlines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&deadlines);
    let writes = Arc::new(Writes::plain().preparing(move |call, stop| {
        seen.lock().unwrap().push(stop.deadline());
        if let Some(sender) = first.lock().unwrap().take() {
            sender.try_send(Command::ReloadPermissions).unwrap();
        }
        (spellings(call.path()), Script::Ready(change()))
    }));
    let mut edits = Edits::new(
        PermissionMode::Ask,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    let initial = edits.session.live.seq;
    edits.session.reload = Some(Reload::new(Sources::new(vec![Ok(ready(
        (*edits.session.live.policy).clone(),
        PermissionMode::Ask,
    ))])));
    let (_, _, bodies) = edits.interactive(1, move |body, sender| match body {
        RecordBody::TurnStarted(_) => *trigger.lock().unwrap() = Some(sender.clone()),
        RecordBody::ApprovalRequested(prompt) => sender
            .try_send(Command::Answer {
                op: prompt.op,
                answer: PromptAnswer::Yes,
            })
            .unwrap(),
        _ => {}
    });
    let deadlines = deadlines.lock().unwrap();
    assert_eq!(deadlines.len(), 2);
    assert_eq!(deadlines[0], deadlines[1]);
    let records = op_records(&bodies, ops(&bodies)[0]);
    assert_eq!(decisions(&records).len(), 1);
    assert_eq!(intents(&records).len(), 1);
    assert_eq!(
        decisions(&records)[0].live_policy.seq,
        initial,
        "cap-only is no new policy"
    );
}

#[test]
fn source_reload_after_approval_keeps_the_original_prepared_target() {
    use super::super::reload::{Script as Sources, ready};
    use crate::frontend::PromptAnswer;
    use crate::session::reload::Reload;

    let writes = Arc::new(Writes::plain().revalidating(|_| {
        Err(WriteFailure::Edit {
            class: EditClass::Stale,
            message: "approved object changed".into(),
        })
    }));
    let mut edits = Edits::new(
        PermissionMode::Ask,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    let mut next = (*edits.session.live.policy).clone();
    next.mode = PermissionMode::ReadOnly;
    next.protected_paths.push("elsewhere".into());
    edits.session.reload = Some(Reload::new(Sources::new(vec![Ok(ready(
        next,
        PermissionMode::FullAuto,
    ))])));
    let (_, _, bodies) = edits.interactive(1, move |body, sender| {
        if let RecordBody::ApprovalRequested(prompt) = body {
            sender.try_send(Command::ReloadPermissions).unwrap();
            sender
                .try_send(Command::Answer {
                    op: prompt.op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
    });
    let records = op_records(&bodies, ops(&bodies)[0]);
    assert_eq!(decisions(&records).len(), 1);
    assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
    assert_eq!(
        outcome(&bodies, ops(&bodies)[0])
            .error
            .as_ref()
            .unwrap()
            .class,
        ErrorClass::PreExecution
    );
    assert_eq!(
        writes.log(),
        ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
    );
    assert_eq!(
        bodies
            .iter()
            .filter(|b| matches!(b, RecordBody::Policy(_)))
            .count(),
        2
    );
}

#[test]
fn an_unanswered_source_question_does_not_hold_a_decided_write_at_its_lock() {
    use super::super::reload::{Script as Sources, comparison};
    use crate::frontend::{PermissionEvent, PromptAnswer};
    use crate::permissions::SecretExclusions;
    use crate::permissions::source_load::{Activity, Attempt};
    use crate::session::reload::Reload;
    use std::sync::atomic::{AtomicBool, Ordering};

    let front = Arc::new(Mutex::new(None::<mpsc::Sender<Command>>));
    let send = Arc::clone(&front);
    let displayed = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&displayed);
    let writes = Arc::new(Writes::plain().installing(move |_| {
        assert!(
            seen.load(Ordering::SeqCst),
            "source question is still unanswered"
        );
        send.lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .try_send(Command::Quit)
            .unwrap();
        Ok("installed original approved target".into())
    }));
    let mut held = policy();
    held.secret_exclusions = Some(SecretExclusions::new(["held/**".parse().unwrap()]));
    let asked = comparison(&held, &[], Activity::Active);
    let mut edits = Edits::with_policy(
        held,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    edits.session.reload = Some(Reload::new(Sources::new(vec![Ok(Attempt::Question(
        asked,
    ))])));
    let (sender, commands) = mpsc::channel(8);
    *front.lock().unwrap() = Some(sender.clone());
    edits.session.events = Box::new(move |event| match event.kind {
        EventKind::Record(appended) => {
            if let RecordBody::ApprovalRequested(prompt) = appended.record.body {
                sender.try_send(Command::ReloadPermissions).unwrap();
                sender
                    .try_send(Command::Answer {
                        op: prompt.op,
                        answer: PromptAnswer::Yes,
                    })
                    .unwrap();
            }
        }
        EventKind::Permissions(PermissionEvent::Question { .. }) => {
            displayed.store(true, Ordering::SeqCst);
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
    assert!(writes.log().iter().any(|entry| entry == "install"));
    assert!(writes.log().iter().any(|entry| entry == "unlock"));
    let bodies = bodies_of(&edits.fs);
    let records = op_records(&bodies, ops(&bodies)[0]);
    assert_eq!(decisions(&records).len(), 1);
    assert_eq!(intents(&records).len(), 1);
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
}
