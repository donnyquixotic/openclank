use super::grants::rewrite_first_header;
use super::*;
use std::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("scope is unavailable for {0}")]
struct ScopeUnavailable(SessionId);

#[derive(Debug, PartialEq, Eq)]
struct Selected {
    session: SessionId,
    worktree: String,
    headers: usize,
    successors: usize,
}

#[derive(Default)]
struct PerSession {
    selected: Mutex<Vec<Selected>>,
    stored: Mutex<Vec<(SessionId, Rule)>>,
    fail: Option<SessionId>,
}

struct Scoped<'a> {
    factory: &'a PerSession,
    session: SessionId,
}

fn first_header(records: &[Record]) -> &Header {
    records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) => Some(header),
            _ => None,
        })
        .unwrap()
}

impl GrantStores for PerSession {
    fn for_session(&self, root: &[Record], records: &[Record]) -> io::Result<Box<dyn Grants + '_>> {
        assert_eq!(first_header(root).session, session_id());
        let header = first_header(records);
        self.selected.lock().unwrap().push(Selected {
            session: header.session,
            worktree: header.worktree.clone(),
            headers: records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::Header(_)))
                .count(),
            successors: records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::SegmentClosed(_)))
                .count(),
        });
        if self.fail == Some(header.session) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                ScopeUnavailable(header.session),
            ));
        }
        Ok(Box::new(Scoped {
            factory: self,
            session: header.session,
        }))
    }
}

impl Grants for Scoped<'_> {
    fn store(&self, rule: &Rule) -> io::Result<Stored> {
        self.factory
            .stored
            .lock()
            .unwrap()
            .push((self.session, rule.clone()));
        Ok(Stored::Stored)
    }
}

fn recover(fs: &SimFs, factory: &PerSession) -> ResumedSession {
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    resume_with_stores(
        &effects,
        &Arc::new(Redactor::new()),
        &layout(),
        &Found,
        factory,
    )
    .unwrap()
}

#[test]
fn identical_root_and_child_rules_use_separate_stores_and_complete_scope_evidence() {
    let (mut root, op) = delegating();
    always_in_child(&mut root);
    let mut child = root.child(op);
    always_in_child(&mut child);
    always_in_child(&mut child);
    child.writer.rotate().unwrap();
    let fs = crash_both(root, child);
    rewrite_first_header(&fs, &child_layout(), |header| {
        header.worktree = "/work/branch".into();
    });
    let factory = PerSession::default();
    let resumed = recover(&fs, &factory);
    assert_eq!(resumed.grants.len(), 3);
    assert_eq!(resumed.pending_grants.len(), 0);
    assert_eq!(
        *factory.selected.lock().unwrap(),
        [
            Selected {
                session: session_id(),
                worktree: "/work/proj".into(),
                headers: 1,
                successors: 0
            },
            Selected {
                session: child_id(),
                worktree: "/work/branch".into(),
                headers: 2,
                successors: 1
            },
        ]
    );
    assert_eq!(
        *factory.stored.lock().unwrap(),
        [
            (session_id(), rule()),
            (child_id(), rule()),
            (child_id(), rule())
        ]
    );
}

#[test]
fn a_selection_failure_keeps_every_child_answer_pending_including_a_missing_proposal() {
    let (mut root, op) = delegating();
    always_in_child(&mut root);
    let mut child = root.child(op);
    let first = always_in_child(&mut child);
    let second = always_in_child_with_rule(&mut child, None);
    let fs = crash_both(root, child);
    let factory = PerSession {
        fail: Some(child_id()),
        ..PerSession::default()
    };
    let resumed = recover(&fs, &factory);
    assert_eq!(resumed.grants.len(), 1);
    assert_eq!(
        resumed
            .pending_grants
            .iter()
            .map(|grant| grant.answer.seq)
            .collect::<Vec<_>>(),
        [first, second]
    );
    for grant in &resumed.pending_grants {
        assert_eq!(grant.error.kind(), io::ErrorKind::PermissionDenied);
        let mut cause: &(dyn Error + 'static) = &grant.error;
        let mut scope = None;
        loop {
            if let Some(error) = cause.downcast_ref::<ScopeUnavailable>() {
                scope = Some(error.0);
                break;
            }
            if let Some(error) = cause
                .downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .and_then(|error| error.downcast_ref::<ScopeUnavailable>())
            {
                scope = Some(error.0);
                break;
            }
            let Some(next) = cause.source() else { break };
            cause = next;
        }
        assert_eq!(scope, Some(child_id()));
    }
    drop(resumed);
    assert_eq!(factory.selected.lock().unwrap().len(), 2);
    assert_eq!(*factory.stored.lock().unwrap(), [(session_id(), rule())]);
    assert_eq!(delegate_outcomes(&fs, op), []);
    assert_eq!(child_copies(&child_records_of(&fs)), []);
}

#[test]
fn existing_closure_copying_selects_no_store_even_when_selection_would_fail() {
    let (mut root, op) = delegating();
    let mut child = root.child(op);
    let answer = always_in_child(&mut child);
    root.append(closure(answer, None, vec![rule()]));
    let fs = crash_both(root, child);
    let factory = PerSession {
        fail: Some(child_id()),
        ..PerSession::default()
    };
    let resumed = recover(&fs, &factory);
    assert_eq!(resumed.grants, []);
    assert_eq!(resumed.pending_grants.len(), 0);
    drop(resumed);
    assert_eq!(*factory.selected.lock().unwrap(), []);
    assert_eq!(*factory.stored.lock().unwrap(), []);
    assert_eq!(child_copies(&child_records_of(&fs)).len(), 1);
    assert_eq!(delegate_outcomes(&fs, op).len(), 1);
}

#[test]
fn an_unlinked_child_never_selects_a_store() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    always_in_child(&mut child);
    let fs = crash_both(root, child);
    rewrite_first_header(&fs, &child_layout(), |header| {
        header.parent = None;
    });
    let factory = PerSession::default();
    let resumed = recover(&fs, &factory);
    assert_eq!(resumed.grants, []);
    assert_eq!(resumed.reconcile, [unreadable()]);
    assert_eq!(*factory.selected.lock().unwrap(), []);
    assert_eq!(*factory.stored.lock().unwrap(), []);
}
