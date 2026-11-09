//! The frozen offering, the capability gate and admission before a read is prepared.

use super::*;

#[test]
fn offering_is_frozen_and_recorded() {
    let backend = Backend::plain();
    let (_, provider, bodies, finished) = turn(
        vec![
            calls(&[("r", "read", r#"{"path":"src/lib.rs"}"#)]),
            calls(&[("l", "list", "{}")]),
            reply("done"),
        ],
        &backend,
    );
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(offered(&bodies), [vec!["grep", "list", "read"]]);
    let specs: Vec<_> = ReadTool::ALL.into_iter().map(ReadTool::spec).collect();
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.tools, specs);
        assert_eq!(request.tool_choice, ToolChoice::Auto);
    }

    // A tool the backend stops performing mid-turn stays offered until the
    // turn ends, and the next turn offers only what it performs.
    let implements = Arc::new(Mutex::new(ReadTool::ALL.to_vec()));
    let narrowing = Arc::clone(&implements);
    let backend = Backend::sharing(
        implements,
        |_, _| false,
        move |_, _| {
            *narrowing.lock().unwrap() = vec![ReadTool::Read];
            Ok("read".to_owned())
        },
    );
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("r", "read", r#"{"path":"a"}"#)]),
        reply("done"),
        reply("again"),
    ]));
    let mut session = session_on(&fs, &provider, Some(backend));
    let cancel = CancellationToken::new();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&cancel)).unwrap();
    session
        .submit("more".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&cancel)).unwrap();
    let requests = provider.requests();
    assert_eq!(requests[0].tools, specs);
    assert_eq!(requests[1].tools, specs);
    assert_eq!(requests[2].tools, [ReadTool::Read.spec()]);
    assert_eq!(
        offered(&bodies_of(&fs)),
        [vec!["grep", "list", "read"], vec!["read"]]
    );

    // Without a backend a turn offers nothing.
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("hi")]));
    let mut session = session_on(&fs, &provider, None);
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(offered(&bodies_of(&fs)), [Vec::<String>::new()]);
    assert_eq!(provider.requests()[0].tool_choice, ToolChoice::None);
}

#[test]
fn tool_capability_is_applied_before_freeze() {
    let backend = Backend::plain();
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("r", "read", r#"{"path":"a"}"#)]),
        reply("done"),
    ]));
    provider
        .tools
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(finished.reason, TurnEnd::Completed);
    let bodies = bodies_of(&fs);
    assert_eq!(offered(&bodies), [Vec::<String>::new()]);
    for request in provider.requests() {
        assert_eq!(request.tools, Vec::new());
        assert_eq!(request.tool_choice, ToolChoice::None);
    }
    let read = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(read.reason, Some(DenyReason::NotOffered));
    assert_eq!(
        result_text(&read),
        "The tool \"read\" is not available this turn; use only the tools offered in this request."
    );
    assert_eq!(backend.log(), Vec::<String>::new());

    // A model that stops taking tools mid-turn is refused before the next
    // request is reserved, and the recorded offering stands.
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("r", "read", r#"{"path":"a"}"#)]),
        reply("never sent"),
    ]));
    let switch = Arc::clone(&provider);
    let backend = Backend::new(
        &ReadTool::ALL,
        |_, _| false,
        move |_, _| {
            switch
                .tools
                .store(false, std::sync::atomic::Ordering::SeqCst);
            Ok("read".to_owned())
        },
    );
    let fs = SimFs::new();
    let mut session = session_on(&fs, &provider, Some(backend));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let bodies = bodies_of(&fs);
    assert_eq!(finished.reason, TurnEnd::Error);
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(offered(&bodies), [vec!["grep", "list", "read"]]);
    let reservations = bodies
        .iter()
        .filter(|body| matches!(body, RecordBody::RequestReserved(_)))
        .count();
    assert_eq!(reservations, 1);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.class == "unsupported" && error.op.is_none()
    )));
}

#[test]
fn admission_order_has_no_argument_access() {
    let backend = Backend::new(&[ReadTool::Read], |_, _| false, |_, _| Ok(String::new()));
    let (_, _, bodies, _) = turn(
        vec![
            calls(&[
                ("a", "read", "{not json"),
                ("b", "grep", r#"{"pattern":"x"}"#),
                ("c", "Read", r#"{"path":"a"}"#),
                ("d", "user_shell", r#"{"command":"ls"}"#),
                ("e", "nothing", "{}"),
            ]),
            reply("done"),
        ],
        &backend,
    );
    let answers: Vec<(Option<DenyReason>, String)> = ops(&bodies)
        .into_iter()
        .map(|op| {
            let records = op_records(&bodies, op);
            assert!(!has_admission(&records), "{records:?}");
            let outcome = outcome(&bodies, op);
            assert_eq!(outcome.status, ToolStatus::NotExecuted);
            (outcome.reason, result_text(&outcome).to_owned())
        })
        .collect();
    assert_eq!(
        answers,
        [
            (
                Some(DenyReason::Disposition),
                "arguments were not valid JSON".to_owned()
            ),
            (
                Some(DenyReason::NotOffered),
                "No tool named \"grep\" exists; use only the tools offered in this request."
                    .to_owned()
            ),
            (
                Some(DenyReason::NotOffered),
                "No tool named \"Read\" exists; use only the tools offered in this request."
                    .to_owned()
            ),
            (
                Some(DenyReason::NotOffered),
                "No tool named \"user_shell\" exists; use only the tools offered in this request."
                    .to_owned()
            ),
            (
                Some(DenyReason::NotOffered),
                "No tool named \"nothing\" exists; use only the tools offered in this request."
                    .to_owned()
            ),
        ]
    );
    assert_eq!(backend.log(), Vec::<String>::new());

    // An accepted call of a stream that was cut never runs.
    let backend = Backend::plain();
    let cut = vec![
        Scripted::Yield(Ok(StreamEvent::Started { response_id: None })),
        Scripted::Yield(Ok(StreamEvent::ToolCallStart {
            index: 0,
            id: "r".to_owned(),
            name: "read".to_owned(),
        })),
        Scripted::Yield(Ok(StreamEvent::ToolCallArgsDelta {
            index: 0,
            text: r#"{"path":"a"}"#.to_owned(),
        })),
        Scripted::Yield(Ok(StreamEvent::ToolCallEnd { index: 0 })),
        Scripted::Yield(Err(crate::provider::ProviderError::Transport {
            reason: "reset".to_owned(),
            usage: crate::provider::UsageSeen::default(),
        })),
    ];
    let (_, _, bodies, finished) = turn(vec![cut], &backend);
    assert_eq!(finished.reason, TurnEnd::Error);
    assert_eq!(ops(&bodies).len(), 1, "the accepted call is recorded");
    for op in ops(&bodies) {
        assert!(!has_admission(&op_records(&bodies, op)));
        let outcome = outcome(&bodies, op);
        assert_eq!(
            (outcome.status, outcome.reason),
            (ToolStatus::NotExecuted, None)
        );
        assert_eq!(
            result_text(&outcome),
            "The turn ended before this call could run."
        );
    }
    assert_eq!(backend.log(), Vec::<String>::new());
}

#[test]
fn schema_failure_is_not_a_permission_decision() {
    let backend = Backend::plain();
    let (_, provider, bodies, finished) = turn(
        vec![
            calls(&[
                ("a", "read", "{}"),
                ("b", "read", r#"{"path":"a","recursive":true}"#),
                ("c", "grep", r#"{"pattern":""}"#),
            ]),
            reply("done"),
        ],
        &backend,
    );
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(provider.requests().len(), 2, "the turn continues");
    let names = ["read", "read", "grep"];
    for (op, name) in ops(&bodies).into_iter().zip(names) {
        let records = op_records(&bodies, op);
        assert_eq!(records.len(), 2, "{records:?}");
        let text = format!("Invalid arguments for \"{name}\"; follow the tool's parameter schema.");
        let outcome = outcome(&bodies, op);
        assert_eq!(
            outcome,
            ToolOutcome {
                op,
                status: ToolStatus::Error,
                reason: None,
                error: Some(ErrorInfo {
                    class: ErrorClass::PreExecution,
                    message: text.clone(),
                }),
                exit: None,
                duration_ms: 0,
                result: Spill::Inline(text),
                capture: None,
                touched: None,
                process: None,
                edit: None,
                envelope: None,
            }
        );
    }
    assert_eq!(backend.log(), Vec::<String>::new());
}
