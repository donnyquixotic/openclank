//! The decision, the durable intent and the outcome of a prepared read.

use super::*;

#[test]
fn read_intent_precedes_runtime() {
    let fs = SimFs::new();
    let durable = fs.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        |_, _| false,
        move |_, _| {
            // What a crash right now would leave holds the intent.
            let crashed = durable.crash(0);
            assert!(
                bodies_of(&crashed)
                    .iter()
                    .any(|body| matches!(body, RecordBody::ToolIntent(_)))
            );
            Ok("fn main() {}".to_owned())
        },
    );
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("r", "read", r#"{"path":"src/main.rs","limit":20}"#)]),
        reply("done"),
    ]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let bodies = bodies_of(&fs);
    let policy = Seq(2);
    let op = ops(&bodies)[0];
    let records = op_records(&bodies, op);
    let [
        RecordBody::ToolCall(call),
        RecordBody::PermissionDecided(decided),
        RecordBody::ToolIntent(intent),
        RecordBody::ToolOutcome(outcome),
    ] = records.as_slice()
    else {
        panic!("unexpected records {records:?}");
    };
    assert_eq!(call.args_display, "");
    let session_id = serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap();
    assert_eq!(
        *decided,
        PermissionDecided {
            op,
            decision: Decision::Allow,
            rule: Some(None),
            reason: "Read-class tool allowed.".to_owned(),
            deny_reason: Some(None),
            policy,
            live_policy: SessionSeq {
                session: session_id,
                seq: policy,
            },
        }
    );
    let canonical = r#"{"args":{"limit":20,"path":"src/main.rs"},"cwd":"/work/proj","observed_absent":[],"preimage_hash":null,"tool":"read"}"#;
    assert_eq!(
        *intent,
        ToolIntent {
            op,
            tool: "read".to_owned(),
            args: Spill::Inline(
                serde_json::from_str(r#"{"path":"src/main.rs","limit":20}"#).unwrap()
            ),
            intent_hash: ContentHash::of(canonical.as_bytes()),
            cwd: "/work/proj".to_owned(),
            preimage: Some(None),
            after: None,
            observed_absent: Vec::new(),
            sandbox: crate::record::AppliedSandbox {
                applied: SandboxKind::None,
                network: false,
                signals_scoped: Some(false),
            },
            read_execution: Some(ReadExecution::InProcess),
            env_policy: ContentHash::of(b"{}"),
            timeout_ms: 30_000,
            policy,
            child: Some(None),
            child_budget_usd: Some(None),
        }
    );
    assert_eq!(
        (outcome.status, outcome.reason, &outcome.error),
        (ToolStatus::Ok, None, &None)
    );
    assert_eq!(result_text(outcome), "fn main() {}");
    assert_eq!(backend.log(), ["prepare src/main.rs", "run src/main.rs"]);
    let sent = &provider.requests()[1].messages;
    assert!(
        sent.iter()
            .flat_map(|message| &message.content)
            .any(|block| matches!(
                block,
                ContentBlock::ToolResult { tool_use_id, text, is_error: false }
                    if tool_use_id == "r" && text == "fn main() {}"
            ))
    );
}

#[test]
fn excluded_read_is_denied_before_intent() {
    let backend = Backend::new(
        &ReadTool::ALL,
        |call, _| path(call) == ".env",
        |_, _| panic!("an excluded read must not run"),
    );
    let (_, _, bodies, finished) = turn(
        vec![calls(&[("r", "read", r#"{"path":".env"}"#)]), reply("done")],
        &backend,
    );
    assert_eq!(finished.reason, TurnEnd::Completed);
    let op = ops(&bodies)[0];
    let records = op_records(&bodies, op);
    let [
        RecordBody::ToolCall(_),
        RecordBody::PermissionDecided(decided),
        RecordBody::ToolOutcome(outcome),
    ] = records.as_slice()
    else {
        panic!("unexpected records {records:?}");
    };
    let text = "The requested path is excluded from file tools.";
    assert_eq!(decided.decision, Decision::Deny);
    assert_eq!(
        decided.deny_reason,
        Some(Some(PolicyDenial::SecretExclusion))
    );
    assert_eq!(decided.reason, text);
    assert_eq!(
        (outcome.status, outcome.reason, outcome.duration_ms),
        (ToolStatus::Denied, Some(DenyReason::SecretExclusion), 0)
    );
    assert_eq!(result_text(outcome), text);
    assert_eq!(backend.log(), ["prepare .env"]);
}

fn failing_backend() -> Arc<Backend> {
    Backend::new(
        &ReadTool::ALL,
        |_, _| false,
        |call, _| match path(call) {
            "io" => Err(io::Error::from(io::ErrorKind::NotFound).into()),
            "failed" => Err(ReadFailure::Failed("not a regular file".to_owned())),
            "late" => Err(Stopped::TimedOut.into()),
            "stopped" => Err(Stopped::Cancelled.into()),
            other => Ok(format!("contents of {other}")),
        },
    )
}

/// Each outcome's status, error class and text, every one after an intent.
fn failures(bodies: &[RecordBody]) -> Vec<(ToolStatus, ErrorClass, String)> {
    ops(bodies)
        .into_iter()
        .map(|op| {
            let records = op_records(bodies, op);
            assert!(
                matches!(records[2], RecordBody::ToolIntent(_)),
                "{records:?}"
            );
            let outcome = outcome(bodies, op);
            let error = outcome.error.clone().unwrap();
            assert_eq!(error.message, result_text(&outcome));
            assert_eq!(outcome.reason, None);
            (outcome.status, error.class, error.message)
        })
        .collect()
}

#[test]
fn read_failures_and_stops_settle_after_intent() {
    let (_, provider, bodies, finished) = turn(
        vec![
            calls(&[
                ("a", "read", r#"{"path":"io"}"#),
                ("b", "read", r#"{"path":"failed"}"#),
            ]),
            calls(&[("c", "grep", r#"{"pattern":"x","path":"late"}"#)]),
            reply("unreachable"),
        ],
        &failing_backend(),
    );
    assert_eq!(
        failures(&bodies),
        [
            (
                ToolStatus::Error,
                ErrorClass::Io,
                "entity not found".to_owned()
            ),
            (
                ToolStatus::Error,
                ErrorClass::Execution,
                "not a regular file".to_owned()
            ),
            (
                ToolStatus::Timeout,
                ErrorClass::Timeout,
                "Read timed out.".to_owned()
            ),
        ]
    );
    // Failures leave the turn going; a timeout ends it.
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(finished.reason, TurnEnd::Error);

    let (_, _, bodies, finished) = turn(
        vec![calls(&[("d", "list", r#"{"path":"stopped"}"#)])],
        &failing_backend(),
    );
    assert_eq!(
        failures(&bodies),
        [(
            ToolStatus::Cancelled,
            ErrorClass::Cancelled,
            "Read cancelled.".to_owned()
        )]
    );
    assert_eq!(finished.reason, TurnEnd::Error);
}

#[test]
fn no_call_runs_after_a_read_stops_so_recovery_stays_provable() {
    for stopping in ["late", "stopped"] {
        let backend = failing_backend();
        let first = format!(r#"{{"path":"{stopping}"}}"#);
        let (fs, provider, bodies, finished) = turn(
            vec![
                calls(&[("a", "read", &first), ("b", "read", r#"{"path":"next"}"#)]),
                reply("unreachable"),
            ],
            &backend,
        );
        assert_eq!(finished.reason, TurnEnd::Error, "{stopping}");
        assert_eq!(provider.requests().len(), 1);
        let [_, second] = ops(&bodies)[..] else {
            panic!("two calls expected");
        };
        assert!(!has_admission(&op_records(&bodies, second)));
        let rest = outcome(&bodies, second);
        assert_eq!((rest.status, rest.reason), (ToolStatus::NotExecuted, None));
        assert_eq!(
            result_text(&rest),
            "The turn ended before this call could run."
        );
        assert_eq!(
            backend.log(),
            [format!("prepare {stopping}"), format!("run {stopping}")]
        );
        let resumed = resume_on(&fs);
        assert_eq!(resumed.reconcile, []);
    }
}

#[test]
fn stop_checks_cancellation_before_its_deadline() {
    let cancel = CancellationToken::new();
    let running = Stop::new(cancel.clone(), Instant::now() + Duration::from_secs(60));
    assert_eq!(running.check(), Ok(()));
    let late = Stop::new(cancel.clone(), Instant::now());
    assert_eq!(late.check(), Err(Stopped::TimedOut));
    cancel.cancel();
    assert_eq!(late.check(), Err(Stopped::Cancelled));
    assert_eq!(running.check(), Err(Stopped::Cancelled));
}
