//! An ordinary step waits past preparation's deadline without consuming its execution budget.

use super::*;
use crate::tools::command::CommandFacts;

#[derive(Clone, Copy, Default)]
struct Timing {
    preparation_deadline: Option<Instant>,
    answer_sent: Option<Instant>,
    approved: Option<Instant>,
    execution: Option<(Instant, Instant)>,
}

struct DeadlineBackend {
    inner: Backend,
    timing: Arc<Mutex<Timing>>,
}

struct Invocation {
    inner: Box<dyn PreparedCommand>,
    timing: Arc<Mutex<Timing>>,
    timeout: Duration,
}

impl CommandBackend for DeadlineBackend {
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure> {
        self.timing.lock().unwrap().preparation_deadline = Some(stop.deadline());
        Ok(Box::new(Invocation {
            inner: self.inner.prepare(call, stop)?,
            timing: Arc::clone(&self.timing),
            timeout: call.timeout(),
        }))
    }
}

impl PreparedCommand for Invocation {
    fn facts(&self) -> CommandFacts<'_> {
        self.inner.facts()
    }
    fn lookup(&self) -> &str {
        self.inner.lookup()
    }
    fn argv(&self) -> &[String] {
        self.inner.argv()
    }
    fn timeout(&self) -> Duration {
        self.timeout
    }
    fn env_policy(&self) -> &ContentHash {
        self.inner.env_policy()
    }
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        spawned: &mut dyn FnMut(),
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        self.timing.lock().unwrap().execution = Some((stop.deadline(), Instant::now()));
        stop.check()?;
        self.inner.run(context, stop, spawned, started)
    }
}

#[derive(Clone, Copy)]
enum DelayedAnswer {
    Yes,
    No,
    Cancel,
}

fn wait_for_expiry(deadline: Instant) {
    while Instant::now() < deadline {
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
}

fn delayed(answer: DelayedAnswer) -> (Vec<RecordBody>, usize, Timing, Arc<FakeProvider>) {
    let fs = SimFs::new();
    let spawned = Arc::new(AtomicUsize::new(0));
    let timing = Arc::new(Mutex::new(Timing::default()));
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("first", "shell", r#"{"argv":["native"],"timeout_s":1}"#)]),
        reply("done"),
    ]));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    let (policy, commands) = current(false);
    config.policy = policy;
    config.commands = commands;
    config.shell = Some(Arc::new(DeadlineBackend {
        inner: Backend {
            fs: fs.clone(),
            spawned: Arc::clone(&spawned),
            result: 0,
            during_prepare: None,
        },
        timing: Arc::clone(&timing),
    }));
    let (sender, receiver) = mpsc::channel(16);
    let front = sender.clone();
    let records = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&records);
    let observed = Arc::clone(&timing);
    let session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| {
            if let EventKind::Record(appended) = event.kind {
                respond_after_expiry(&appended.record.body, answer, &front, &observed);
                seen.lock().unwrap().push(appended.record.body);
            }
        }),
    )
    .unwrap();
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "go".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Stdin,
        }))
        .unwrap();
    block_on(session.run(receiver, Ending::Interactive, CancellationToken::new())).unwrap();
    let records = records.lock().unwrap().clone();
    let timing = *timing.lock().unwrap();
    (records, spawned.load(Ordering::SeqCst), timing, provider)
}

fn respond_after_expiry(
    body: &RecordBody,
    answer: DelayedAnswer,
    front: &mpsc::Sender<Command>,
    timing: &Mutex<Timing>,
) {
    if let RecordBody::ApprovalRequested(request) = body {
        let deadline = timing.lock().unwrap().preparation_deadline.unwrap();
        wait_for_expiry(deadline);
        let now = Instant::now();
        assert!(now >= deadline);
        timing.lock().unwrap().answer_sent = Some(now);
        front
            .try_send(match answer {
                DelayedAnswer::Yes => Command::Answer {
                    op: request.op,
                    answer: PromptAnswer::Yes,
                },
                DelayedAnswer::No => Command::Answer {
                    op: request.op,
                    answer: PromptAnswer::No,
                },
                DelayedAnswer::Cancel => Command::Cancel,
            })
            .unwrap();
    }
    if matches!(body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Yes) {
        timing.lock().unwrap().approved = Some(Instant::now());
    }
    if matches!(body, RecordBody::TurnFinished(_)) {
        front.try_send(Command::Quit).unwrap();
    }
}

#[test]
fn ordinary_delayed_yes_gets_a_fresh_execution_deadline_and_completes() {
    let (records, spawned, timing, provider) = delayed(DelayedAnswer::Yes);
    assert!(timing.answer_sent.unwrap() >= timing.preparation_deadline.unwrap());
    assert_eq!(
        spawned, 1,
        "approval must not consume the command's execution budget"
    );
    let (deadline, entered) = timing.execution.unwrap();
    let began = deadline.checked_sub(Duration::from_secs(1)).unwrap();
    assert!(began >= timing.approved.unwrap());
    assert!(began <= entered);
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Ok && outcome.process.unwrap().reaped && outcome.capture.is_some())).count(),1);
    assert!(
        records.iter().any(
            |record| matches!(record,RecordBody::ToolIntent(intent) if intent.timeout_ms==1000)
        )
    );
}

#[test]
fn delayed_no_or_cancel_never_starts_execution() {
    for answer in [DelayedAnswer::No, DelayedAnswer::Cancel] {
        let (records, spawned, timing, _) = delayed(answer);
        assert!(timing.answer_sent.unwrap() >= timing.preparation_deadline.unwrap());
        assert_eq!(spawned, 0);
        assert!(timing.execution.is_none());
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        assert!(records.iter().any(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::No)));
        assert!(records.iter().any(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied)));
    }
}
