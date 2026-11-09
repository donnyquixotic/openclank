//! Offered read tools: the frozen offering, admission in order, the durable
//! intent before the read, how a read ends, and what a crash leaves.

use std::io;
use std::time::Instant;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::provider::{StreamEvent, ToolChoice};
use crate::record::{
    Decision, DenyReason, ErrorClass, ErrorInfo, Op, PermissionDecided, PolicyDenial,
    ReadExecution, SessionSeq, Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{
    Prepared, PreparedRead, ReadBackend, ReadCall, ReadFailure, ReadTool, Stop, Stopped,
};
use fake::Scripted;

type Run = dyn Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync;
type Prepare = dyn Fn(&ReadCall) -> bool + Send + Sync;

/// A backend whose preparation and reads a test scripts, logging each step.
struct Backend {
    implements: Arc<Mutex<Vec<ReadTool>>>,
    /// Says whether a call is excluded.
    prepare: Box<Prepare>,
    run: Arc<Run>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Backend {
    fn new(
        implements: &[ReadTool],
        prepare: impl Fn(&ReadCall) -> bool + Send + Sync + 'static,
        run: impl Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::sharing(Arc::new(Mutex::new(implements.to_vec())), prepare, run)
    }

    /// As [`Backend::new`], performing what `implements` holds when asked.
    fn sharing(
        implements: Arc<Mutex<Vec<ReadTool>>>,
        prepare: impl Fn(&ReadCall) -> bool + Send + Sync + 'static,
        run: impl Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            implements,
            prepare: Box::new(prepare),
            run: Arc::new(run),
            log: Arc::default(),
        })
    }

    /// Implements every read tool and reads `contents of <path>`.
    fn plain() -> Arc<Self> {
        Self::new(
            &ReadTool::ALL,
            |_| false,
            |call, _| Ok(format!("contents of {}", path(call))),
        )
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn path(call: &ReadCall) -> &str {
    match call {
        ReadCall::Grep(args) => args.path(),
        ReadCall::List(args) => args.path(),
        ReadCall::Read(args) => args.path(),
    }
}

impl ReadBackend for Backend {
    fn implements(&self, tool: ReadTool) -> bool {
        self.implements.lock().unwrap().contains(&tool)
    }

    fn prepare(&self, call: &ReadCall, _: &Stop) -> Prepared {
        self.log
            .lock()
            .unwrap()
            .push(format!("prepare {}", path(call)));
        if (self.prepare)(call) {
            return Prepared::Excluded;
        }
        Prepared::Ready(Box::new(Ready {
            call: call.clone(),
            run: Arc::clone(&self.run),
            log: Arc::clone(&self.log),
        }))
    }
}

struct Ready {
    call: ReadCall,
    run: Arc<Run>,
    log: Arc<Mutex<Vec<String>>>,
}

impl PreparedRead for Ready {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.log
            .lock()
            .unwrap()
            .push(format!("run {}", path(&self.call)));
        (self.run)(&self.call, stop)
    }
}

/// A session on `fs` whose reads run on `backend`.
fn session_on(fs: &SimFs, provider: &Arc<FakeProvider>, backend: Option<Arc<Backend>>) -> Session {
    let mut setup = setup(Arc::clone(provider), &PLAIN);
    setup.reads = backend.map(|backend| backend as Arc<dyn ReadBackend>);
    Session::start(writer(fs), setup, Box::new(|_| {})).unwrap()
}

/// Runs one turn of `responses` on `backend` and returns the file's records.
fn turn(
    responses: Vec<Vec<Scripted>>,
    backend: &Arc<Backend>,
) -> (SimFs, Arc<FakeProvider>, Vec<RecordBody>, TurnFinished) {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(responses));
    let mut session = session_on(&fs, &provider, Some(Arc::clone(backend)));
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let bodies = bodies_of(&fs);
    (fs, provider, bodies, finished)
}

fn bodies_of(fs: &SimFs) -> Vec<RecordBody> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect()
}

/// Every record of operation `op`, in file order.
fn op_records(bodies: &[RecordBody], op: Op) -> Vec<&RecordBody> {
    bodies
        .iter()
        .filter(|body| match body {
            RecordBody::ToolCall(record) => record.op == op,
            RecordBody::PermissionDecided(record) => record.op == op,
            RecordBody::ToolIntent(record) => record.op == op,
            RecordBody::ToolOutcome(record) => record.op == op,
            _ => false,
        })
        .collect()
}

fn ops(bodies: &[RecordBody]) -> Vec<Op> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call.op),
            _ => None,
        })
        .collect()
}

fn outcome(bodies: &[RecordBody], op: Op) -> ToolOutcome {
    match op_records(bodies, op).last() {
        Some(RecordBody::ToolOutcome(outcome)) => outcome.clone(),
        other => panic!("op {op:?} ends in {other:?}"),
    }
}

fn result_text(outcome: &ToolOutcome) -> &str {
    match &outcome.result {
        Spill::Inline(text) => text,
        Spill::Spilled(_) => panic!("a short result spilled"),
    }
}

fn offered(bodies: &[RecordBody]) -> Vec<Vec<String>> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => {
                Some(started.tools.as_ref().unwrap().as_slice().to_vec())
            }
            _ => None,
        })
        .collect()
}

fn has_admission(records: &[&RecordBody]) -> bool {
    records.iter().any(|body| {
        matches!(
            body,
            RecordBody::PermissionDecided(_) | RecordBody::ToolIntent(_)
        )
    })
}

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
        |_| false,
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
        |_| false,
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
    let backend = Backend::new(&[ReadTool::Read], |_| false, |_, _| Ok(String::new()));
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

#[test]
fn read_intent_precedes_runtime() {
    let fs = SimFs::new();
    let durable = fs.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        |_| false,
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
        |call| path(call) == ".env",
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

#[test]
fn read_failures_and_stops_settle_after_intent() {
    let backend = Backend::new(
        &ReadTool::ALL,
        |_| false,
        |call, _| match path(call) {
            "io" => Err(io::Error::from(io::ErrorKind::NotFound).into()),
            "failed" => Err(ReadFailure::Failed("not a regular file".to_owned())),
            "late" => Err(Stopped::TimedOut.into()),
            _ => Err(Stopped::Cancelled.into()),
        },
    );
    let (_, _, bodies, finished) = turn(
        vec![
            calls(&[
                ("a", "read", r#"{"path":"io"}"#),
                ("b", "read", r#"{"path":"failed"}"#),
                ("c", "grep", r#"{"pattern":"x","path":"late"}"#),
                ("d", "list", r#"{"path":"stopped"}"#),
            ]),
            reply("done"),
        ],
        &backend,
    );
    assert_eq!(finished.reason, TurnEnd::Completed);
    let settled: Vec<(ToolStatus, ErrorClass, String)> = ops(&bodies)
        .into_iter()
        .map(|op| {
            let records = op_records(&bodies, op);
            assert!(
                matches!(records[2], RecordBody::ToolIntent(_)),
                "{records:?}"
            );
            let outcome = outcome(&bodies, op);
            let error = outcome.error.clone().unwrap();
            assert_eq!(error.message, result_text(&outcome));
            assert_eq!(outcome.reason, None);
            (outcome.status, error.class, error.message)
        })
        .collect();
    assert_eq!(
        settled,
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
            (
                ToolStatus::Cancelled,
                ErrorClass::Cancelled,
                "Read cancelled.".to_owned()
            ),
        ]
    );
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

#[test]
fn a_cancel_while_preparing_stops_before_any_decision() {
    let cancel = CancellationToken::new();
    let cancelling = cancel.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        move |_| {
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
fn a_cancel_while_reading_settles_the_read_and_stops_the_turn() {
    let cancel = CancellationToken::new();
    let cancelling = cancel.clone();
    let backend = Backend::new(
        &ReadTool::ALL,
        |_| false,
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
        move |_| {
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
        |_| false,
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
    let effects: Arc<dyn crate::record::Effects> = Arc::new(crashed.clone());
    let resumed = crate::record::resume(
        &effects,
        &Arc::new(Redactor::new()),
        &Layout::new(PathBuf::from("/data/sessions/s")),
        &NoRecoveryEffects,
        &NoRecoveryEffects,
    )
    .unwrap();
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
        |_| panic!("prepare failed"),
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

struct NoRecoveryEffects;

impl crate::record::Inspector for NoRecoveryEffects {
    fn inspect(&self, _: &ToolIntent) -> String {
        panic!("an evidenced read must not be inspected");
    }
}

impl crate::record::Grants for NoRecoveryEffects {
    fn store(&self, _: &crate::record::Rule) -> io::Result<crate::record::Stored> {
        panic!("a read must not store a grant");
    }
}
