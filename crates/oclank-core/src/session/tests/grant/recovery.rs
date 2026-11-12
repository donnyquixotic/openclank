use super::*;
use crate::record::{Effects, Grants, Inspected, Inspector, Stored, ToolStatus};
use std::io;

#[derive(Default)]
struct Store(Mutex<usize>);

impl Grants for Store {
    fn store(&self, _: &Rule) -> io::Result<Stored> {
        *self.0.lock().unwrap() += 1;
        Ok(Stored::Stored)
    }
}
impl Inspector for Store {
    fn inspect(&self, _: &str, _: &str) -> Inspected {
        panic!("a failed grant created no filesystem effect")
    }
}

#[test]
fn reopen_closes_and_settles_a_live_failed_grant_only_once() {
    let mut h = harness(Vec::new());
    let (op, answer) = pending(&mut h.session);
    let id = h.session.writer.session();
    let ran = h.session.fail_grant(answer, "failed").unwrap();
    finish(&mut h.session, ran, &CancellationToken::new());
    let queued = h.session.submit("queued".into(), InputSource::Tui).unwrap();
    drop(h.session);
    let fs = h.fs.crash(0);
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let redactor = Arc::new(Redactor::new());
    let layout = Layout::new(PathBuf::from("/data/sessions/s"));
    let store = Store::default();
    let mut resumed = crate::record::resume(&effects, &redactor, &layout, &store, &store).unwrap();
    assert_eq!(resumed.grants.len(), 1);
    assert_eq!(
        resumed.grants[0].answer,
        SessionSeq {
            session: id,
            seq: answer
        }
    );
    assert_eq!(resumed.reconcile, []);
    resumed.publish_policy(policy()).unwrap();
    drop(resumed);
    let again = crate::record::resume(&effects, &redactor, &layout, &store, &store).unwrap();
    assert_eq!(again.grants, []);
    assert!(again.pending_grants.is_empty());
    assert_eq!(again.replay.queued_inputs, [queued]);
    assert_eq!(*store.0.lock().unwrap(), 1);
    let entries = bodies(&fs);
    assert_eq!(entries.iter().filter(|body| matches!(body, RecordBody::Policy(policy) if policy.from_answer == Some(SessionSeq {session:id, seq:answer}))).count(),1);
    assert_eq!(entries.iter().filter(|body| matches!(body, RecordBody::ToolOutcome(outcome) if outcome.op == op && outcome.status == ToolStatus::NotExecuted && outcome.reason == Some(crate::record::DenyReason::Resumed))).count(),1);
}
