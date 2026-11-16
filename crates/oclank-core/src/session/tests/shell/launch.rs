//! Worker boundaries and ordinary dispatch pin serialized native launch and consent.

use super::*;
mod boundary;
mod dispatch;
use crate::capture::CaptureContext;
use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, JsonObject, ProcessIdentity, Spill,
};
use crate::tools::command::{
    CommandBackend, CommandFacts, CommandFailure, PreparedCommand, ReleasedCommand,
};
use crate::tools::{ShellCall, Stop, Stopped};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Backend {
    fs: SimFs,
    spawned: Arc<AtomicUsize>,
    result: usize,
    during_prepare: Option<tokio::sync::mpsc::Sender<Command>>,
}

struct Prepared {
    fs: SimFs,
    spawned: Arc<AtomicUsize>,
    result: usize,
    roots: [Spelling; 2],
    env: ContentHash,
    argv: Vec<String>,
    lookup: String,
}

impl CommandBackend for Backend {
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure> {
        stop.check()?;
        if self.result == 7 {
            return Err(CommandFailure::Stopped(Stopped::TimedOut));
        }
        if self.result == 8 {
            stop.cancel().cancel();
            return Err(CommandFailure::Stopped(Stopped::Cancelled));
        }
        if let Some(sender) = &self.during_prepare {
            sender.blocking_send(Command::ReloadPermissions).unwrap();
            sender
                .blocking_send(Command::Submit(crate::frontend::Submission {
                    text: "queued during metadata".into(),
                    attachments: vec![],
                    images: vec![],
                    source: InputSource::Tui,
                }))
                .unwrap();
        }
        Ok(Box::new(Prepared {
            fs: self.fs.clone(),
            spawned: Arc::clone(&self.spawned),
            result: self.result,
            roots: [spelling("data"), spelling("canonical-data")],
            env: ContentHash::of(b"{}"),
            argv: {
                let mut argv = call.argv().to_vec();
                if self.result == 15 {
                    argv[0] = "different".into();
                }
                argv
            },
            lookup: if self.result == 10 {
                format!("/{}/z", vec!["\u{1}".repeat(254); 16].join("/"))
            } else {
                "/native".into()
            },
        }))
    }
}

impl PreparedCommand for Prepared {
    fn facts(&self) -> CommandFacts<'_> {
        CommandFacts {
            values: vec![],
            spellings: vec![],
            data_roots: [&self.roots[0], &self.roots[1]],
            names: if self.result == 11 {
                ["native", "native", "sh"]
            } else {
                ["native"; 3]
            },
            canonical: if self.result == 11 {
                "/bin/sh"
            } else {
                "/native"
            },
            worktree_components: None,
            words: &self.argv[1..],
            arguments: vec![],
            floor_paths: FloorPathFacts {
                root_targets: RootTargets::NoRoot,
                output_outside_git: None,
            },
        }
    }
    fn lookup(&self) -> &str {
        &self.lookup
    }

    fn argv(&self) -> &[String] {
        &self.argv
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(5)
    }
    fn env_policy(&self) -> &ContentHash {
        &self.env
    }
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        _: &Stop,
        spawned: &mut dyn FnMut(),
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        let durable = self.fs.crash(0);
        let records = durable_records(&durable);
        assert!(
            matches!(records.last().unwrap().body, RecordBody::ToolIntent(_)),
            "intent must be synced before actual spawn"
        );
        if self.result == 4 {
            return Err(CommandFailure::Spawn(std::io::ErrorKind::PermissionDenied));
        }
        assert_ne!(self.result, 5, "worker disconnect fixture");
        self.spawned.fetch_add(1, Ordering::SeqCst);
        spawned();
        if !started(
            ProcessIdentity {
                pid: 41,
                start_time: 9,
                boot_id: "fixture".into(),
            },
            42,
        ) {
            return Err(CommandFailure::Abandoned);
        }
        assert!(
            durable_records(&self.fs.crash(0))
                .iter()
                .any(|record| matches!(record.body, RecordBody::ProcessStarted(_))),
            "identity acknowledgement must be durable"
        );
        match self.result {
            1 => return Err(CommandFailure::Wait(std::io::ErrorKind::NotFound)),
            2 => return Err(CommandFailure::NoExitAfterKill),
            _ => {}
        }
        let mut stdout = context.collector().unwrap();
        stdout.push(b"out").unwrap();
        let mut stderr = context.collector().unwrap();
        stderr.push(b"err").unwrap();
        Ok(ReleasedCommand {
            status: ToolStatus::Ok,
            error: None,
            message: "Command exited with code 0.".into(),
            exit: Some(crate::record::Exit::Code(0)),
            process: crate::record::ProcessOutcome {
                pgid: Some(42),
                reaped: self.result != 3,
                ownership: if self.result == 3 {
                    crate::record::Ownership::Unknown
                } else {
                    crate::record::Ownership::Known
                },
            },
            duration: Duration::from_millis(2),
            stdout: if self.result == 6 {
                Err(crate::capture::CaptureError::CountOverflow)
            } else {
                stdout.finish()
            },
            stderr: stderr.finish(),
        })
    }
}

fn durable_records(fs: &SimFs) -> Vec<Record> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn args() -> JsonObject {
    serde_json::from_value(json!({"argv":["native"],"timeout_s":5})).unwrap()
}

fn approve(session: &mut Session, op: Seq) {
    let hash = admit::intent_hash("shell", &args(), session.writer.worktree(), None, &[]);
    session
        .append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash.clone(),
            display: "shell: native".into(),
            for_session: None,
        }))
        .unwrap();
    session
        .append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash,
            answer: Answer::Yes,
            rule: None,
        }))
        .unwrap();
}

fn prepare(
    session: &mut Session,
    fs: &SimFs,
    result: usize,
    spawned: &Arc<AtomicUsize>,
) -> (shell_worker::Worker, shell_prepared::PreparedShell) {
    let cancel = CancellationToken::new();
    let backend = Arc::new(Backend {
        fs: fs.clone(),
        spawned: Arc::clone(spawned),
        result,
        during_prepare: None,
    });
    let call = ShellCall::validate(&args()).unwrap();
    let (worker, prepared) = block_on(session.prepare_shell(
        backend,
        call.into(),
        Stop::new(cancel.clone(), Instant::now() + Duration::from_secs(5)),
        &cancel,
    ))
    .unwrap();
    (worker, prepared.unwrap())
}

#[test]
fn synced_intent_and_started_precede_released_capture_publication() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 0, &spawned);
    let op = call(&mut session);
    assert!(matches!(
        session
            .decide_shell(op, prepared.command().facts().view())
            .unwrap(),
        Admission::Ask(None)
    ));
    approve(&mut session, op);
    assert_eq!(
        block_on(session.launch_shell(
            worker,
            prepared,
            op,
            args(),
            &CancellationToken::new(),
            LaunchApproval::Yes
        ))
        .unwrap(),
        admit::Ran::Finished
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    let RecordBody::ToolOutcome(outcome) = &session.records.last().unwrap().body else {
        panic!("outcome missing")
    };
    assert_eq!(outcome.exit, Some(crate::record::Exit::Code(0)));
    assert_eq!(outcome.capture.unwrap().stdout.bytes_total, 3);
    assert_eq!(outcome.capture.unwrap().stderr.bytes_total, 3);
    assert!(outcome.process.unwrap().reaped);
    let RecordBody::ToolIntent(intent) = &session
        .records
        .iter()
        .find(|record| matches!(record.body, RecordBody::ToolIntent(_)))
        .unwrap()
        .body
    else {
        unreachable!()
    };
    assert!(intent.sandbox.network);
    assert_eq!(intent.args, Spill::Inline(args()));
    assert_eq!(intent.timeout_ms, 5000);
    assert_eq!(decision(&session, op).decision, Decision::Ask);
}

#[test]
fn same_sequence_live_deny_after_yes_settles_without_second_decision_or_spawn() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 0, &spawned);
    let op = call(&mut session);
    session
        .decide_shell(op, prepared.command().facts().view())
        .unwrap();
    approve(&mut session, op);
    let frozen = session.snapshot.clone();
    let (_, commands) = current(true);
    session.live.commands = Arc::new(commands);
    assert_eq!(session.live.seq, frozen.seq);
    block_on(session.launch_shell(
        worker,
        prepared,
        op,
        args(),
        &CancellationToken::new(),
        LaunchApproval::Yes,
    ))
    .unwrap();
    assert_eq!(spawned.load(Ordering::SeqCst), 0);
    assert_eq!(decision(&session, op).decision, Decision::Ask);
    assert!(
        matches!(&session.records.last().unwrap().body,RecordBody::ToolOutcome(outcome) if outcome.reason==Some(DenyReason::Rule))
    );
    assert!(
        !session
            .records
            .iter()
            .any(|record| matches!(record.body, RecordBody::ToolIntent(_)))
    );
}

#[test]
fn worker_unreaped_failures_halt_without_outcome_or_capture_publication() {
    for result in [1, 2] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let spawned = Arc::new(AtomicUsize::new(0));
        let (worker, prepared) = prepare(&mut session, &fs, result, &spawned);
        let op = call(&mut session);
        session
            .decide_shell(op, prepared.command().facts().view())
            .unwrap();
        approve(&mut session, op);
        assert!(matches!(
            block_on(session.launch_shell(
                worker,
                prepared,
                op,
                args(),
                &CancellationToken::new(),
                LaunchApproval::Yes
            )),
            Err(SessionError::SupervisorHalt(_))
        ));
        assert!(
            matches!(&durable_records(&fs.crash(0)).last().unwrap().body,RecordBody::Error(error) if error.class=="supervisor")
        );
        assert!(!session.records.iter().any(|record| matches!(
            record.body,
            RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
        )));
    }
}
