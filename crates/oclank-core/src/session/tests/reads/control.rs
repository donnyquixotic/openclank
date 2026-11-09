//! Cancellation, input while a read waits, and what a crash or a lost worker leaves.

use super::*;

#[test]
fn a_cancel_while_preparing_stops_before_any_decision() {
    let cancel = CancellationToken::new();
    let cancelling = cancel.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        move |_, _| {
            cancelling.cancel();
            false
        },
        |_, _| panic!("a cancelled read must not run"),
    );
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![calls(&[
        ("a", "read", r#"{"path":"a"}"#),
        ("b", "read", r#"{"path":"b"}"#),
    ])]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&cancel)).unwrap();
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    let bodies = bodies_of(&fs);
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
    assert_eq!(backend.log(), ["prepare a"]);
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn a_front_end_cancel_reaches_a_waiting_preparation() {
    let fs = SimFs::new();
    let (sender, commands) = mpsc::channel(64);
    let sender = Mutex::new(Some(sender));
    let backend = Backend::new(
        &ReadTool::ALL,
        move |_, stop| {
            sender
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .try_send(Command::Cancel)
                .unwrap();
            // Preparation waits until the engine has delivered the cancel
            // to its stop, as a slow metadata walk would.
            let started = Instant::now();
            while stop.check().is_ok() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "no cancel arrived"
                );
                std::thread::yield_now();
            }
            false
        },
        |_, _| panic!("a cancelled read must not run"),
    );
    let provider = Arc::new(FakeProvider::new(vec![calls(&[
        ("a", "read", r#"{"path":"a"}"#),
        ("b", "read", r#"{"path":"b"}"#),
    ])]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let bodies = bodies_of(&fs);
    for op in ops(&bodies) {
        assert!(!has_admission(&op_records(&bodies, op)));
        let outcome = outcome(&bodies, op);
        assert_eq!(
            (outcome.status, outcome.reason),
            (ToolStatus::NotExecuted, None)
        );
    }
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::TurnFinished(finished) if finished.reason == TurnEnd::Cancelled
    )));
    assert_eq!(backend.log(), ["prepare a"]);
}

#[test]
fn a_cancel_while_reading_settles_the_read_and_stops_the_turn() {
    let cancel = CancellationToken::new();
    let cancelling = cancel.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        |_, _| false,
        move |_, stop| {
            cancelling.cancel();
            stop.check()?;
            Ok("unreachable".to_owned())
        },
    );
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![calls(&[
        ("a", "read", r#"{"path":"a"}"#),
        ("b", "read", r#"{"path":"b"}"#),
    ])]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&cancel)).unwrap();
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    let bodies = bodies_of(&fs);
    let [first, second] = ops(&bodies)[..] else {
        panic!("two calls expected");
    };
    let read = outcome(&bodies, first);
    assert_eq!(read.status, ToolStatus::Cancelled);
    assert_eq!(result_text(&read), "Read cancelled.");
    let rest = outcome(&bodies, second);
    assert_eq!((rest.status, rest.reason), (ToolStatus::NotExecuted, None));
    assert!(!has_admission(&op_records(&bodies, second)));
    assert_eq!(backend.log(), ["prepare a", "run a"]);
}

fn submission(text: &str) -> crate::frontend::Submission {
    crate::frontend::Submission {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Stdin,
    }
}

/// Waits until a crash would keep a `user_input` holding `text`.
fn wait_for_durable_input(fs: &SimFs, text: &str) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if bodies_of(&fs.crash(0))
            .iter()
            .any(|body| matches!(body, RecordBody::UserInput(input) if input.text == text))
        {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

#[test]
fn input_is_recorded_while_a_read_prepares_and_runs() {
    let fs = SimFs::new();
    let (sender, commands) = mpsc::channel(64);
    let preparing = (Mutex::new(Some(sender.clone())), fs.clone());
    let running = (Mutex::new(Some(sender)), fs.clone());
    let backend = Backend::new(
        &ReadTool::ALL,
        move |_, _| {
            let sender = preparing.0.lock().unwrap().take().unwrap();
            sender
                .try_send(Command::Submit(submission("while preparing")))
                .unwrap();
            assert!(wait_for_durable_input(&preparing.1, "while preparing"));
            false
        },
        move |_, _| {
            let sender = running.0.lock().unwrap().take().unwrap();
            sender
                .try_send(Command::Submit(submission("while reading")))
                .unwrap();
            assert!(wait_for_durable_input(&running.1, "while reading"));
            Ok("read".to_owned())
        },
    );
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("a", "read", r#"{"path":"a"}"#)]),
        reply("done"),
        reply("next"),
    ]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let bodies = bodies_of(&fs);
    let read = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(read.status, ToolStatus::Ok);
    let delivered: Vec<&[Seq]> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.inputs.as_slice()),
            _ => None,
        })
        .collect();
    assert_eq!(delivered.len(), 2, "the queued inputs start the next turn");
    assert_eq!(delivered[1].len(), 2);
}

#[test]
fn a_crash_during_a_read_settles_it_as_interrupted_on_resume() {
    let fs = SimFs::new();
    let live = fs.clone();
    let crashed = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&crashed);
    let backend = Backend::new(
        &ReadTool::ALL,
        |_, _| false,
        move |_, _| {
            *kept.lock().unwrap() = Some(live.crash(0));
            Ok("read".to_owned())
        },
    );
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("a", "read", r#"{"path":"a"}"#)]),
        reply("done"),
    ]));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(&backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let crashed = crashed.lock().unwrap().take().unwrap();
    let resumed = resume_on(&crashed);
    assert_eq!(resumed.reconcile, []);
    drop(resumed);
    let bodies = bodies_of(&crashed);
    let read = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(
        (read.status, read.reason),
        (ToolStatus::Interrupted, Some(DenyReason::Resumed))
    );
    assert_eq!(
        result_text(&read),
        "Read interrupted; no result was recorded and nothing was rerun."
    );
    assert_eq!(
        backend.log(),
        ["prepare a", "run a"],
        "resume reran nothing"
    );
}

#[test]
fn a_lost_worker_ends_the_session_with_the_call_open() {
    let backend = Backend::new(
        &ReadTool::ALL,
        |_, _| panic!("prepare failed"),
        |_, _| Ok(String::new()),
    );
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![calls(&[(
        "a",
        "read",
        r#"{"path":"a"}"#,
    )])]));
    let mut session = session_on(&fs, &provider, Some(backend));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let error = block_on(session.run_turn(&CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::ReadWorker), "{error:?}");
    let bodies = bodies_of(&fs);
    assert_eq!(op_records(&bodies, ops(&bodies)[0]).len(), 1);
}
