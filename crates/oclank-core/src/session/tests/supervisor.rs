//! An unreaped supervisor stops the session after its exact error is durable.

use super::*;
use crate::frontend::{Command, Submission};
use crate::record::sim::Fault;
use crate::record::{ProcessIdentity, ProcessStarted};
use crate::session::supervisor::Cause;

fn pending(session: &mut Session, started: bool) -> (Seq, Seq) {
    let input = session.submit("first".into(), InputSource::Tui).unwrap();
    session.start_turn(1, vec![input]).unwrap();
    let op = ownership::operation(session, None);
    if started {
        session
            .append(RecordBody::ProcessStarted(ProcessStarted {
                op,
                supervisor: ProcessIdentity {
                    pid: 41,
                    start_time: 9,
                    boot_id: "fixture boot".into(),
                },
                pgid: 42,
            }))
            .unwrap();
    }
    session
        .handle(
            inbox::Inbound::Command(Command::Submit(Submission {
                text: "queued".into(),
                attachments: Vec::new(),
                images: Vec::new(),
                source: InputSource::Tui,
            })),
            Some(&CancellationToken::new()),
        )
        .unwrap();
    (op, Seq(session.writer.next_seq().0 - 1))
}

fn records(fs: &SimFs) -> Vec<Record> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn halt_syncs_its_exact_error_and_leaves_all_work_unsettled() {
    for started in [false, true] {
        for cause in [
            Cause::Wait(std::io::ErrorKind::PermissionDenied),
            Cause::NoExitAfterKill,
        ] {
            let mut h = harness(Vec::new());
            let (op, queued) = pending(&mut h.session, started);
            let session = h.session.writer.session();
            let before = h.session.writer.next_seq();
            let error = h.session.halt_supervisor(op, cause).unwrap_err();
            assert_eq!(h.session.writer.next_seq(), Seq(before.0 + 1));
            assert!(matches!(error,SessionError::SupervisorHalt(id) if id==session));
            let durable = h.fs.crash(0);
            let entries = records(&durable);
            assert!(
                matches!(&entries.last().unwrap().body,RecordBody::Error(error) if error.class=="supervisor" && error.op==Some(op) && error.message==format!("OpenClank could not confirm that this command's supervisor stopped: {cause}. The command is not settled and this session stops here. Run oclank --resume {session} to settle it."))
            );
            assert!(!entries.iter().any(|record| matches!(
                record.body,
                RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
            )));
            assert_eq!(
                entries
                    .iter()
                    .filter(|record| matches!(record.body, RecordBody::ToolCall(_)))
                    .count(),
                1
            );
            let replay = Replay::fold(&entries, &h.session.writer.payloads()).unwrap();
            assert_eq!(replay.queued_inputs, [queued]);
            assert_eq!(replay.open_turn, Some(1));
        }
    }
}

#[test]
fn halt_write_size_and_sync_failure_is_not_a_fatal_marker() {
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let (op, _) = pending(&mut h.session, false);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            h.session.halt_supervisor(op, Cause::NoExitAfterKill),
            Err(SessionError::Write(_))
        ));
        let emitted=h.events.lock().unwrap().iter().filter(|event| matches!(&event.kind,EventKind::Record(appended) if matches!(&appended.record.body,RecordBody::Error(error) if error.class=="supervisor"))).count();
        assert_eq!(emitted, usize::from(step == 2));
        assert!(!h.bodies().iter().any(|body| matches!(
            body,
            RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
        )));
    }
}
