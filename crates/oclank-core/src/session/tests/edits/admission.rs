//! An edit allowed by the mode, from the call to the outcome, and every way
//! it settles before a decision.

use super::*;

/// The records of the one edit `bodies` holds.
fn the_edit(bodies: &[RecordBody]) -> (Op, Vec<&RecordBody>) {
    let [op] = ops(bodies)[..] else {
        panic!("expected one call");
    };
    (op, op_records(bodies, op))
}

/// The decision of an edit the mode allows, in `session`.
fn allowed(op: Op, session: crate::record::SessionId) -> PermissionDecided {
    PermissionDecided {
        op,
        decision: Decision::Allow,
        rule: Some(None),
        reason: "Edit-class tool allowed.".to_owned(),
        deny_reason: Some(None),
        policy: Seq(2),
        live_policy: crate::record::SessionSeq {
            session,
            seq: Seq(2),
        },
    }
}

/// The intent of the edit [`edit`] calls for, from [`change`].
fn expected_intent(op: Op) -> ToolIntent {
    let args = json!({"path": "src/lib.rs", "old_string": "before", "new_string": "after"});
    let canonical = format!(
        r#"{{"args":{args},"cwd":"/work/proj","observed_absent":[],"preimage_hash":"{}","tool":"edit"}}"#,
        ContentHash::of(b"before").as_str()
    );
    ToolIntent {
        op,
        tool: "edit".to_owned(),
        args: Spill::Inline(serde_json::from_value(args).unwrap()),
        intent_hash: ContentHash::of(canonical.as_bytes()),
        cwd: "/work/proj".to_owned(),
        preimage: Some(change().preimage().cloned()),
        after: Some(change().after),
        observed_absent: Vec::new(),
        sandbox: crate::record::AppliedSandbox {
            applied: SandboxKind::None,
            network: false,
            signals_scoped: Some(false),
        },
        read_execution: None,
        env_policy: ContentHash::of(b"{}"),
        timeout_ms: 30_000,
        policy: Seq(2),
        child: Some(None),
        child_budget_usd: Some(None),
    }
}

/// The order of the decision, the change display and the intent.
fn event_order(events: &Mutex<Vec<Event>>) -> Vec<&'static str> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Change { .. } => Some("change"),
            EventKind::Record(appended) => match appended.record.body {
                RecordBody::PermissionDecided(_) => Some("decided"),
                RecordBody::ToolIntent(_) => Some("intent"),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn an_allowed_edit_is_decided_displayed_made_durable_and_installed() {
    let fs_seen: Arc<Mutex<Option<SimFs>>> = Arc::default();
    let seen = Arc::clone(&fs_seen);
    let intent_durable = Arc::new(Mutex::new(false));
    let durable = Arc::clone(&intent_durable);
    let writes = Arc::new(Writes::plain().installing(move |_| {
        let fs = seen.lock().unwrap().clone().unwrap();
        // What survives a crash now, with nothing unsynced kept.
        *durable.lock().unwrap() = lines_of(&fs.crash(0))
            .iter()
            .any(|line| line.contains(r#""type":"tool_intent""#));
        Ok("Applied edit to src/lib.rs: 1 lines removed, 1 lines added.".to_owned())
    }));
    let edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    *fs_seen.lock().unwrap() = Some(edits.fs.clone());
    let (edits, bodies) = edits.turn();
    assert!(
        *intent_durable.lock().unwrap(),
        "installed only after a synced intent"
    );
    let (op, records) = the_edit(&bodies);
    let [
        RecordBody::ToolCall(call),
        RecordBody::PermissionDecided(decided),
        RecordBody::ToolIntent(intent),
        RecordBody::ToolOutcome(outcome),
    ] = &records[..]
    else {
        panic!("unexpected records {records:?}");
    };
    assert_eq!(
        (call.tool.as_str(), call.args_display.as_str()),
        ("edit", "")
    );
    assert_eq!(*decided, allowed(op, edits.session.writer.session()));
    assert_eq!(*intent, expected_intent(op));
    assert_eq!(
        (outcome.status, outcome.reason, outcome.error.clone()),
        (ToolStatus::Ok, None, None)
    );
    assert_eq!(
        outcome.edit.map(|edit| edit.class),
        Some(EditClass::Applied)
    );
    assert_eq!(
        outcome.touched,
        Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(ContentHash::of(b"before")),
            after: Some(ContentHash::of(b"after")),
            mode_before: Some(Mode::Regular),
            mode_after: Some(Mode::Regular),
        }])
    );
    assert_eq!(
        result_text(outcome),
        "Applied edit to src/lib.rs: 1 lines removed, 1 lines added."
    );
    assert_eq!(
        writes.log(),
        [
            "prepare src/lib.rs",
            "lock",
            "revalidate",
            "install",
            "unlock"
        ]
    );
    assert_eq!(edits.displays(), [(op, change().display)]);
    assert_eq!(event_order(&edits.events), ["decided", "change", "intent"]);
}

#[test]
fn a_creation_records_its_absent_path_and_no_preimage() {
    let created = Change {
        target: Target::Created("src/new/file.rs".to_owned()),
        display: "write src/new/file.rs (new file, 1 lines)\n+x\n".to_owned(),
        ..change()
    };
    let ready = created;
    let writes = Arc::new(
        Writes::plain()
            .preparing(move |call, _| (spellings(call.path()), Script::Ready(ready.clone()))),
    );
    let call = (
        "w".to_owned(),
        "write".to_owned(),
        json!({"path": "src/new/file.rs", "content": "x"}).to_string(),
    );
    let (_, bodies) = Edits::new(
        PermissionMode::FullAuto,
        vec![outputs(&[call]), reply("done")],
        writes,
    )
    .turn();
    let (op, records) = the_edit(&bodies);
    let [intent] = intents(&records)[..] else {
        panic!("expected one intent");
    };
    assert_eq!(intent.preimage, Some(None));
    assert_eq!(intent.observed_absent, ["src/new/file.rs"]);
    let outcome = outcome(&bodies, op);
    assert_eq!(
        outcome.touched,
        Some(vec![Touched {
            path: "src/new/file.rs".to_owned(),
            before: None,
            after: Some(ContentHash::of(b"after")),
            mode_before: None,
            mode_after: Some(Mode::Regular),
        }])
    );
}

#[test]
fn edit_admission_denies_before_content() {
    let protected = Policy {
        mode: PermissionMode::AutoEdit,
        protected_paths: vec!["docs/locked".to_owned()],
        ..policy()
    };
    // Each requested path, the spelling preparation classified for it, what
    // it found, and the restriction that spelling reaches.
    let credential = format!("src/{KNOWN}");
    let cases = [
        (
            "a/.env",
            "a/.env",
            Script::Ready(change()),
            PolicyDenial::SecretExclusion,
        ),
        (
            "docs/locked/x.md",
            "docs/locked/x.md",
            Script::Ready(change()),
            PolicyDenial::ProtectedPath,
        ),
        (
            "src/lib.rs",
            "docs/locked",
            Script::Failed(WriteFailure::Refused("too large".to_owned())),
            PolicyDenial::ProtectedPath,
        ),
        (
            "src/link",
            credential.as_str(),
            Script::Ready(change()),
            PolicyDenial::CredentialInArguments,
        ),
        (
            "src/lib.rs",
            "src/lib.rs",
            Script::Denied(PolicyDenial::ProtectedPath),
            PolicyDenial::ProtectedPath,
        ),
    ];
    for (path, classified, script, expected) in cases {
        // The backend is handed the restrictions its spelling reaches; a
        // scripted denial stands for one the policy does not hold.
        let mut log = vec![format!("prepare {path}")];
        if !matches!(script, Script::Denied(_)) {
            log.push(format!("restricted {expected:?}"));
        }
        let script = Mutex::new(Some(script));
        let classified = spellings(classified);
        let writes = Arc::new(Writes::plain().preparing(move |_, _| {
            let script = script.lock().unwrap().take().unwrap();
            (classified.clone(), script)
        }));
        let (edits, bodies) = Edits::with_policy(
            protected.clone(),
            vec![outputs(&[edit("e", path)]), reply("done")],
            Arc::clone(&writes),
        )
        .turn();
        let (op, records) = the_edit(&bodies);
        let [decided] = decisions(&records)[..] else {
            panic!("expected one decision for {path}");
        };
        assert_eq!(
            (decided.decision, decided.deny_reason),
            (Decision::Deny, Some(Some(expected))),
            "{path}"
        );
        let outcome = outcome(&bodies, op);
        assert_eq!(
            (outcome.status, outcome.reason),
            (ToolStatus::Denied, Some(DenyReason::from(expected)))
        );
        let text = result_text(&outcome);
        assert!(
            !text.contains("locked") && !text.contains(".env") && !text.contains("src/"),
            "class-only text: {text}"
        );
        assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
        assert_eq!(edits.displays(), [], "no display of a denied change");
        assert_eq!(writes.log(), log, "nothing past preparation");
    }
}

/// Makes the failure a scripted preparation finds.
type Failure = Box<dyn Fn() -> WriteFailure + Send + Sync>;

#[test]
fn edit_classes_settle_before_any_decision() {
    let failures: Vec<(Failure, Option<EditClass>, &str)> = vec![
        (
            Box::new(|| {
                WriteFailure::Edit {
                class: EditClass::NoMatch,
                message: "old_string was not found in src/lib.rs; read the file again and copy the text exactly (edit class: no_match).".to_owned(),
            }
            }),
            Some(EditClass::NoMatch),
            "old_string was not found in src/lib.rs; read the file again and copy the text exactly (edit class: no_match).",
        ),
        (
            Box::new(|| WriteFailure::Edit {
                class: EditClass::Ambiguous,
                message: "occurs 2 times (edit class: ambiguous).".to_owned(),
            }),
            Some(EditClass::Ambiguous),
            "occurs 2 times (edit class: ambiguous).",
        ),
        (
            Box::new(|| {
                WriteFailure::Edit {
                class: EditClass::Stale,
                message: "src/lib.rs was not read in this session; read it before editing (edit class: stale).".to_owned(),
            }
            }),
            Some(EditClass::Stale),
            "src/lib.rs was not read in this session; read it before editing (edit class: stale).",
        ),
        (
            Box::new(|| WriteFailure::Edit {
                class: EditClass::Malformed,
                message: "old_string is empty (edit class: malformed).".to_owned(),
            }),
            Some(EditClass::Malformed),
            "old_string is empty (edit class: malformed).",
        ),
        (
            Box::new(|| WriteFailure::Refused("File is too large to edit.".to_owned())),
            None,
            "File is too large to edit.",
        ),
        (
            Box::new(|| WriteFailure::Io(std::io::ErrorKind::PermissionDenied.into())),
            None,
            "Could not read src/lib.rs: permission denied.",
        ),
    ];
    for (failure, class, message) in failures {
        let writes = Arc::new(
            Writes::plain()
                .preparing(move |call, _| (spellings(call.path()), Script::Failed(failure()))),
        );
        let (edits, bodies) = Edits::new(
            PermissionMode::AutoEdit,
            vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
            Arc::clone(&writes),
        )
        .turn();
        let (op, records) = the_edit(&bodies);
        assert_eq!(records.len(), 2, "a call and its outcome only: {records:?}");
        let outcome = outcome(&bodies, op);
        assert_eq!((outcome.status, outcome.reason), (ToolStatus::Error, None));
        assert_eq!(
            outcome
                .error
                .clone()
                .map(|error| (error.class, error.message)),
            Some((ErrorClass::PreExecution, message.to_owned()))
        );
        assert_eq!(outcome.edit.map(|edit| edit.class), class);
        assert_eq!(result_text(&outcome), message);
        assert_eq!(
            (outcome.touched, outcome.capture, outcome.exit),
            (None, None, None)
        );
        assert_eq!(edits.displays(), []);
        assert_eq!(writes.log(), ["prepare src/lib.rs"]);
    }
}

#[test]
fn a_schema_failure_reaches_no_backend() {
    let writes = Arc::new(Writes::plain());
    let calls = [
        (
            "e".to_owned(),
            "edit".to_owned(),
            json!({"path": "a", "old_string": "x"}).to_string(),
        ),
        (
            "w".to_owned(),
            "write".to_owned(),
            json!({"path": "a", "content": 7}).to_string(),
        ),
    ];
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&calls), reply("done")],
        Arc::clone(&writes),
    )
    .turn();
    for (op, name) in ops(&bodies).into_iter().zip(["edit", "write"]) {
        let records = op_records(&bodies, op);
        assert_eq!(decisions(&records), Vec::<&PermissionDecided>::new());
        let outcome = outcome(&bodies, op);
        assert_eq!(
            result_text(&outcome),
            format!("Invalid arguments for \"{name}\"; follow the tool's parameter schema.")
        );
        assert_eq!(outcome.edit, None, "a schema failure has no edit class");
    }
    assert_eq!(writes.log(), Vec::<String>::new());
}

#[test]
fn a_write_as_long_as_one_call_can_carry_reaches_the_backend() {
    let writes = Arc::new(Writes::plain());
    let frame = json!({"path": "big.txt", "content": ""}).to_string().len();
    let content = "x".repeat(crate::provider::MAX_ARGS_BYTES - frame);
    let call = (
        "w".to_owned(),
        "write".to_owned(),
        json!({"path": "big.txt", "content": content}).to_string(),
    );
    assert_eq!(call.2.len(), crate::provider::MAX_ARGS_BYTES);
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[call]), reply("done")],
        Arc::clone(&writes),
    )
    .turn();
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
    assert_eq!(writes.log()[0], "prepare big.txt");
}

#[test]
fn exclusion_between_preparation_and_drain_denies() {
    for ready in [true, false] {
        let (sender, commands) = mpsc::channel(64);
        let sender = Mutex::new(Some(sender));
        let publish: Arc<Mutex<Option<std_mpsc::Sender<Policy>>>> = Arc::default();
        let publisher = Arc::clone(&publish);
        let writes = Arc::new(Writes::plain().preparing(move |call, _| {
            if let Some(sender) = sender.lock().unwrap().take() {
                publisher
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .send(excluding(PermissionMode::AutoEdit, "src/**"))
                    .unwrap();
                sender
                    .try_send(Command::Submit(submission("later")))
                    .unwrap();
            }
            let script = if ready {
                Script::Ready(change())
            } else {
                Script::Failed(WriteFailure::Edit {
                    class: EditClass::NoMatch,
                    message: "src/lib.rs (edit class: no_match)".to_owned(),
                })
            };
            (spellings(call.path()), script)
        }));
        let edits = Edits::new(
            PermissionMode::AutoEdit,
            vec![
                outputs(&[edit("e", "src/lib.rs")]),
                reply("done"),
                reply("again"),
            ],
            Arc::clone(&writes),
        );
        *publish.lock().unwrap() = Some(edits.publish.clone());
        let (fs, events, bodies) = edits.run(commands);
        let op = ops(&bodies)[0];
        let records = op_records(&bodies, op);
        let [decided] = decisions(&records)[..] else {
            panic!("expected one decision");
        };
        assert_eq!(
            decided.deny_reason,
            Some(Some(PolicyDenial::SecretExclusion))
        );
        assert_eq!(
            decided.live_policy.seq,
            latest_policy(&fs),
            "the new policy"
        );
        assert_eq!(decided.policy, Seq(2), "the turn's snapshot");
        let outcome = outcome(&bodies, op);
        assert_eq!(outcome.status, ToolStatus::Denied);
        assert!(
            !result_text(&outcome).contains("no_match"),
            "no failure text"
        );
        assert_eq!(displays(&events), []);
        assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
        assert_eq!(
            writes.log(),
            [
                "prepare src/lib.rs",
                "prepare src/lib.rs",
                "restricted SecretExclusion"
            ]
        );
    }
}
