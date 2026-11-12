//! Offered read tools: the frozen offering, admission in order, the durable
//! intent before the read, how a read ends, and what a crash leaves. This
//! file holds the scripted backend and the record helpers the tests share.

use std::collections::VecDeque;
use std::io;
use std::time::Instant;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::permissions::SecretExclusions;
use crate::provider::{StreamEvent, ToolChoice};
use crate::record::{
    Decision, DenyReason, ErrorClass, ErrorInfo, Op, PermissionDecided, PolicyDenial,
    ReadExecution, SessionSeq, Spill, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::{
    Prepared, PreparedRead, ReadBackend, ReadCall, ReadFailure, ReadTool, Stop, Stopped,
};
use fake::Scripted;

mod control;
mod exclusions;
mod guidance;
mod offering;
mod refresh;
mod runtime;

type Run = dyn Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync;
type Prepare = dyn Fn(&ReadCall, &Stop) -> bool + Send + Sync;

/// A backend whose preparation and reads a test scripts, logging each step.
pub(super) struct Backend {
    implements: Arc<Mutex<Vec<ReadTool>>>,
    /// Says whether a call is excluded.
    prepare: Box<Prepare>,
    run: Arc<Run>,
    log: Arc<Mutex<Vec<String>>>,
    /// What each turn's guidance is, in turn order; empty once used up.
    guidance: Mutex<VecDeque<Result<String, String>>>,
}

impl Backend {
    fn new(
        implements: &[ReadTool],
        prepare: impl Fn(&ReadCall, &Stop) -> bool + Send + Sync + 'static,
        run: impl Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::sharing(Arc::new(Mutex::new(implements.to_vec())), prepare, run)
    }

    /// As [`Backend::new`], performing what `implements` holds when asked.
    fn sharing(
        implements: Arc<Mutex<Vec<ReadTool>>>,
        prepare: impl Fn(&ReadCall, &Stop) -> bool + Send + Sync + 'static,
        run: impl Fn(&ReadCall, &Stop) -> Result<String, ReadFailure> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            implements,
            prepare: Box::new(prepare),
            run: Arc::new(run),
            log: Arc::default(),
            guidance: Mutex::default(),
        })
    }

    /// Implements every read tool and reads `contents of <path>`.
    pub(super) fn plain() -> Arc<Self> {
        Self::new(
            &ReadTool::ALL,
            |_, _| false,
            |call, _| Ok(format!("contents of {}", path(call))),
        )
    }

    /// What was prepared and run, without the turns' guidance loads.
    pub(super) fn log(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| *entry != "guidance")
            .cloned()
            .collect()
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

    fn turn_guidance(&self, _: &SecretExclusions, _: &Stop) -> Result<String, ReadFailure> {
        self.log.lock().unwrap().push("guidance".to_owned());
        match self.guidance.lock().unwrap().pop_front() {
            Some(Ok(text)) => Ok(text),
            Some(Err(text)) => Err(ReadFailure::Failed(text)),
            None => Ok(String::new()),
        }
    }

    fn prepare(&self, call: &ReadCall, _: &SecretExclusions, stop: &Stop) -> Prepared {
        self.log
            .lock()
            .unwrap()
            .push(format!("prepare {}", path(call)));
        if (self.prepare)(call, stop) {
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

pub(super) fn bodies_of(fs: &SimFs) -> Vec<RecordBody> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect()
}

/// Every record of operation `op`, in file order.
pub(super) fn op_records(bodies: &[RecordBody], op: Op) -> Vec<&RecordBody> {
    bodies
        .iter()
        .filter(|body| match body {
            RecordBody::ToolCall(record) => record.op == op,
            RecordBody::PermissionDecided(record) => record.op == op,
            RecordBody::ApprovalRequested(record) => record.op == op,
            RecordBody::ApprovalAnswered(record) => record.op == op,
            RecordBody::ToolIntent(record) => record.op == op,
            RecordBody::ToolOutcome(record) => record.op == op,
            _ => false,
        })
        .collect()
}

pub(super) fn ops(bodies: &[RecordBody]) -> Vec<Op> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call.op),
            _ => None,
        })
        .collect()
}

pub(super) fn outcome(bodies: &[RecordBody], op: Op) -> ToolOutcome {
    match op_records(bodies, op).last() {
        Some(RecordBody::ToolOutcome(outcome)) => outcome.clone(),
        other => panic!("op {op:?} ends in {other:?}"),
    }
}

pub(super) fn result_text(outcome: &ToolOutcome) -> &str {
    match &outcome.result {
        Spill::Inline(text) => text,
        Spill::Spilled(_) => panic!("a short result spilled"),
    }
}

pub(super) fn offered(bodies: &[RecordBody]) -> Vec<Vec<String>> {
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

/// A front-end submission of `text`.
pub(super) fn submission(text: &str) -> crate::frontend::Submission {
    crate::frontend::Submission {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Stdin,
    }
}

/// Resumes the session on `fs`, which no evidenced read may need inspected.
pub(super) fn resume_on(fs: &SimFs) -> crate::record::ResumedSession {
    let effects: Arc<dyn crate::record::Effects> = Arc::new(fs.clone());
    crate::record::resume(
        &effects,
        &Arc::new(Redactor::new()),
        &Layout::new(PathBuf::from("/data/sessions/s")),
        &NoRecoveryEffects,
        &NoRecoveryEffects,
    )
    .unwrap()
}

struct NoRecoveryEffects;

impl crate::record::Inspector for NoRecoveryEffects {
    fn inspect(&self, _worktree: &str, _: &str) -> crate::record::Inspected {
        panic!("an evidenced read must not be inspected");
    }
}

impl crate::record::Grants for NoRecoveryEffects {
    fn store(&self, _: &crate::record::Rule) -> io::Result<crate::record::Stored> {
        panic!("a read must not store a grant");
    }
}
