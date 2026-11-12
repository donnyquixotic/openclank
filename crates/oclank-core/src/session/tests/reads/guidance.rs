//! A turn's repository guidance: where its prefix carries it, and how a
//! guidance failure refuses the turn while keeping its input.

use super::*;

fn guided(turns: &[Result<&str, &str>]) -> Arc<Backend> {
    let backend = Backend::plain();
    backend.guidance.lock().unwrap().extend(
        turns
            .iter()
            .map(|turn| turn.map(str::to_owned).map_err(str::to_owned)),
    );
    backend
}

#[test]
fn turn_guidance_sits_between_the_contract_and_the_role() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("one"), reply("two")]));
    let backend = guided(&[Ok("Repository guidance from AGENTS.md:\nUse tabs.\n")]);
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.system = vec![
        SystemBlock {
            text: "contract".to_owned(),
            cache_boundary: false,
        },
        SystemBlock {
            text: "role".to_owned(),
            cache_boundary: true,
        },
    ];
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    for text in ["first", "second"] {
        session
            .submit(text.to_owned(), InputSource::ExecArg)
            .unwrap();
        block_on(session.run_turn(&CancellationToken::new())).unwrap();
    }
    let requests = provider.requests();
    let texts = |index: usize| -> Vec<String> {
        requests[index]
            .system
            .iter()
            .map(|block| block.text.clone())
            .collect()
    };
    assert_eq!(
        texts(0),
        [
            "contract",
            "Repository guidance from AGENTS.md:\nUse tabs.\n",
            "role"
        ]
    );
    assert!(!requests[0].system[1].cache_boundary);
    assert!(requests[0].system[2].cache_boundary);
    // Each turn loads its own; the second found none.
    assert_eq!(texts(1), ["contract", "role"]);
    let hashes: Vec<ContentHash> = bodies_of(&fs)
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.context.prefix_hash.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        hashes,
        [
            ContentHash::of(b"contractRepository guidance from AGENTS.md:\nUse tabs.\nrole"),
            ContentHash::of(b"contractrole"),
        ]
    );
}

#[test]
fn unreadable_guidance_starts_no_turn_and_keeps_the_input() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("after the fix")]));
    let backend = guided(&[Err("AGENTS.md is larger than 32 KiB")]);
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let error = block_on(session.run_turn(&CancellationToken::new())).unwrap_err();
    assert!(
        matches!(&error, SessionError::Guidance(message) if message == "AGENTS.md is larger than 32 KiB"),
        "{error:?}"
    );
    let bodies = bodies_of(&fs);
    assert!(!bodies.iter().any(|body| matches!(
        body,
        RecordBody::TurnStarted(_) | RecordBody::RequestReserved(_)
    )));
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.class == "pre_execution" && error.op.is_none()
    )));
    assert_eq!(provider.requests().len(), 0);
    // The input is still waiting, and the next turn delivers it.
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(finished.reason, TurnEnd::Completed);
}

#[test]
fn a_refused_turn_waits_for_the_user_interactively_and_fails_headless() {
    // Headless: the run fails with the input kept.
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![]));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(guided(&[Err("unreadable")]) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let (_sender, commands) = mpsc::channel(4);
    let error =
        block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::Guidance(_)), "{error:?}");

    // Interactively: no retry until a command arrives, then one attempt.
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("fixed")]));
    let backend = guided(&[Err("unreadable"), Ok("")]);
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    let (sender, commands) = mpsc::channel(4);
    sender
        .try_send(Command::Submit(submission("again")))
        .unwrap();
    sender.try_send(Command::Quit).unwrap();
    drop(sender);
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let loads = backend
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| *entry == "guidance")
        .count();
    // The refusal held the input until the user's command, which quit.
    assert_eq!(loads, 1, "the refused input was retried");
    assert_eq!(provider.requests().len(), 0);
}

#[test]
fn a_cancel_while_guidance_loads_ends_the_turn_before_any_request() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("unsent")]));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(Arc::new(Stopping) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&cancel)).unwrap();
    assert_eq!(finished.reason, TurnEnd::Cancelled);
    assert_eq!(provider.requests().len(), 0);
    assert!(
        !bodies_of(&fs)
            .iter()
            .any(|body| matches!(body, RecordBody::Error(_)))
    );
}

/// A backend whose guidance load sees its stop.
struct Stopping;

impl ReadBackend for Stopping {
    fn implements(&self, _: ReadTool) -> bool {
        false
    }

    fn turn_guidance(&self, _: &SecretExclusions, stop: &Stop) -> Result<String, ReadFailure> {
        stop.check()?;
        Ok(String::new())
    }

    fn prepare(&self, _: &ReadCall, _: &SecretExclusions, _: &Stop) -> Prepared {
        Prepared::Excluded
    }
}

#[test]
fn an_interactive_refusal_retries_after_the_users_next_input() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("fixed")]));
    let backend = guided(&[Err("unreadable"), Ok("")]);
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let (sender, commands) = mpsc::channel(4);
    // The user answers the refusal with more input, and the session ends
    // once the retried turn has finished.
    let sink: EventSink = Box::new(move |event| {
        if let EventKind::Record(appended) = &event.kind {
            match appended.record.body {
                RecordBody::Error(_) => {
                    sender
                        .try_send(Command::Submit(submission("again")))
                        .unwrap();
                }
                RecordBody::TurnFinished(_) => sender.try_send(Command::Quit).unwrap(),
                _ => {}
            }
        }
    });
    let mut session = Session::start(writer(&fs), config, sink).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    assert_eq!(provider.requests().len(), 1, "one turn ran after the fix");
    let delivered: Vec<usize> = bodies_of(&fs)
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.inputs.len()),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, [2], "both inputs reach the one turn");
}

/// A backend whose guidance load sends `commands` to the front-end and
/// waits for the engine to act on them before it finishes as `finish` says.
struct Waiting {
    sender: Mutex<Option<mpsc::Sender<Command>>>,
    commands: Vec<Command>,
    /// Whether the load waits for its stop to say cancelled.
    until_cancelled: bool,
    fs: SimFs,
    finish: Result<String, String>,
}

impl ReadBackend for Waiting {
    fn implements(&self, _: ReadTool) -> bool {
        false
    }

    fn turn_guidance(&self, _: &SecretExclusions, stop: &Stop) -> Result<String, ReadFailure> {
        if let Some(sender) = self.sender.lock().unwrap().take() {
            for command in &self.commands {
                sender.try_send(command.clone()).unwrap();
            }
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            let acted = if self.until_cancelled {
                stop.check().is_err()
            } else {
                bodies_of(&self.fs)
                    .iter()
                    .filter(|body| matches!(body, RecordBody::Bindings(_)))
                    .count()
                    == 2
            };
            if acted {
                break;
            }
            thread::yield_now();
        }
        self.finish.clone().map_err(ReadFailure::Failed)
    }

    fn prepare(&self, _: &ReadCall, _: &SecretExclusions, _: &Stop) -> Prepared {
        Prepared::Excluded
    }
}

#[test]
fn a_cancel_while_guidance_loads_wins_over_its_failure() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("unsent")]));
    let (sender, commands) = mpsc::channel(4);
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.reads = Some(Arc::new(Waiting {
        sender: Mutex::new(Some(sender)),
        commands: vec![Command::Cancel],
        until_cancelled: true,
        fs: fs.clone(),
        finish: Err("unreadable".to_owned()),
    }) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let last = block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(last, RunCompletion::Completed(Some(TurnEnd::Cancelled)));
    assert_eq!(provider.requests().len(), 0);
    assert!(
        !bodies_of(&fs)
            .iter()
            .any(|body| matches!(body, RecordBody::Error(_)))
    );
}

#[test]
fn a_model_switched_while_guidance_loads_serves_the_turn_it_records() {
    let fs = SimFs::new();
    let first = Arc::new(FakeProvider::new(vec![]));
    let other = Arc::new(FakeProvider::new(vec![reply("from the other model")]));
    let (sender, commands) = mpsc::channel(4);
    let mut config = setup(Arc::clone(&first), &PLAIN);
    config.models = Arc::new(FakeModels {
        models: vec![("vendor/other".to_owned(), Arc::clone(&other))],
        prices: None,
        refusal: None,
    });
    config.reads = Some(Arc::new(Waiting {
        sender: Mutex::new(Some(sender)),
        commands: vec![Command::SetModel(Binding {
            endpoint: "fake".to_owned(),
            model: "vendor/other".to_owned(),
            effort: None,
        })],
        until_cancelled: false,
        fs: fs.clone(),
        finish: Ok(String::new()),
    }) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(first.requests().len(), 0, "the old model serves nothing");
    assert_eq!(other.requests().len(), 1);
    let bodies = bodies_of(&fs);
    let latest = bodies
        .iter()
        .enumerate()
        .filter(|(_, body)| matches!(body, RecordBody::Bindings(_)))
        .map(|(index, _)| Seq(u64::try_from(index).unwrap() + 1))
        .next_back()
        .unwrap();
    let started = bodies
        .iter()
        .find_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.bindings),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        started, latest,
        "the turn records the bindings its requests use"
    );
}
