//! Private transactions prove durable answer/store/load/closure ordering without offering always.

use super::*;
use crate::permissions::source_load::{
    Attempt, GrantRequest, Loaded, PolicySource, Ready, Request, SourceError, SourceFuture,
    StoreFuture,
};
use crate::permissions::{CommandRules, LiteralProjection, SourceEnvelope, SourceKind};
use crate::record::{GrantDecline, Record, Stored};
use crate::session::grant::transaction::{Closed, Outcome};
use crate::session::reload::Reload;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

mod control;
mod faults;

const RULE: &str = "version=1\n[[rule]]\nname='selected'\nexecutable='/native'\neffect='write'";

fn loaded(repository: Option<&str>, global: Option<&str>) -> Loaded {
    let project = |kind, text: Option<&str>| {
        text.map(|text| {
            SourceEnvelope::parse(kind, Some(text.as_bytes()))
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .screen_credentials(&Redactor::new())
                .unwrap()
                .project_literals(&Redactor::new(), |literal, _| {
                    Ok::<_, ()>(LiteralProjection::Present(literal.as_str().to_owned()))
                })
                .unwrap()
        })
    };
    let repository = project(SourceKind::Repository, repository);
    let global = project(SourceKind::Global, global);
    let commands = CommandRules::from_sources(global.as_ref(), repository.as_ref(), None).unwrap();
    let mut policy = policy();
    policy.rules = repository
        .iter()
        .chain(global.iter())
        .flat_map(|source| source.rules.iter().cloned())
        .collect();
    Loaded {
        policy,
        commands,
        max_mode: PermissionMode::FullAuto,
        diagnostics: vec![],
    }
}
fn proposal() -> Rule {
    loaded(Some(RULE), None).policy.rules.remove(0)
}

struct Source {
    fs: SimFs,
    stored: Mutex<Option<Result<Stored, SourceError>>>,
    loads: Mutex<VecDeque<Result<Attempt, SourceError>>>,
    trace: Mutex<Vec<&'static str>>,
    requests: Mutex<Vec<Request>>,
    calls: AtomicUsize,
}
impl Source {
    fn new(
        fs: &SimFs,
        stored: Result<Stored, SourceError>,
        loads: Vec<Result<Attempt, SourceError>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            fs: fs.clone(),
            stored: Mutex::new(Some(stored)),
            loads: Mutex::new(loads.into()),
            trace: Mutex::new(vec![]),
            requests: Mutex::new(vec![]),
            calls: AtomicUsize::new(0),
        })
    }
}
impl PolicySource for Source {
    fn store(&self, request: GrantRequest) -> StoreFuture {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let records = records(&self.fs.crash(0));
        assert!(records.iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always && answer.rule.as_ref()==Some(&request.rule))), "store started before durable answer");
        assert!(!records.iter().any(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())), "closure preceded store");
        self.trace.lock().unwrap().push("store");
        let result = self.stored.lock().unwrap().take().expect("one store only");
        Box::pin(async move {
            yield_once().await;
            result
        })
    }
    fn attempt(&self, request: Request) -> SourceFuture {
        assert_eq!(self.calls.load(Ordering::SeqCst), 1);
        self.trace.lock().unwrap().push("load");
        self.requests.lock().unwrap().push(request);
        let result = self
            .loads
            .lock()
            .unwrap()
            .pop_front()
            .expect("one planned fresh source pass");
        Box::pin(async move {
            yield_once().await;
            result
        })
    }
}
async fn yield_once() {
    let mut yielded = false;
    poll_fn(move |cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}
fn ready(loaded: Loaded) -> Attempt {
    Attempt::Ready(Ready {
        loaded,
        deferred: None,
    })
}
fn attach(h: &mut Harness, source: &Arc<Source>) {
    h.session.reload = Some(Reload::new(source.clone()));
}
fn records(fs: &SimFs) -> Vec<Record> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn closed(outcome: Outcome) -> Closed {
    let Outcome::Closed(closed) = outcome else {
        panic!("transaction held");
    };
    closed
}
fn no_execution(h: &Harness) {
    assert!(!h.bodies().iter().any(|body| matches!(
        body,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_) | RecordBody::ToolOutcome(_)
    )));
}

#[test]
fn synced_answer_precedes_store_and_fresh_load_precedes_durable_closure() {
    let mut h = harness(vec![]);
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![Ok(ready(loaded(Some(RULE), None)))],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let snapshot = h.session.snapshot.clone();
    let result =
        closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
    assert_eq!(source.trace.lock().unwrap().as_slice(), ["store", "load"]);
    assert_eq!(result.answer, answer);
    assert_eq!(
        result.rule,
        Some(crate::record::RuleRef {
            policy: result.state.seq,
            index: 0
        })
    );
    assert_eq!(result.declined, None);
    assert!(Arc::ptr_eq(
        &h.session.snapshot.commands,
        &snapshot.commands
    ));
    assert_eq!(h.session.snapshot.seq, snapshot.seq);
    assert!(Arc::ptr_eq(
        &result.state.commands,
        &h.session.live.commands
    ));
    let durable = records(&h.fs.crash(0));
    assert!(durable.iter().any(|record|record.seq==result.state.seq && matches!(&record.body,RecordBody::Policy(policy) if policy.source==ConfigSource::AlwaysAnswer && policy.from_answer==Some(SessionSeq{session:h.session.writer.session(),seq:answer}))));
    assert!(!h.session.grant_pending());
    no_execution(&h);
    assert!(matches!(
        block_on(h.session.commit_grant(answer, &CancellationToken::new())),
        Err(SessionError::GrantAnswer(_))
    ));
    assert_eq!(source.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn an_equal_settings_load_still_writes_its_own_closure_and_refreshes_the_companion() {
    let mut h = harness(vec![]);
    let initial = loaded(Some(RULE), None);
    h.session.publish_policy(initial.policy).unwrap();
    h.session.live.commands = Arc::new(initial.commands);
    let before = h.session.live.clone();
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![Ok(ready(loaded(Some(RULE), None)))],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let result =
        closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
    assert!(result.state.seq > before.seq);
    assert_eq!(result.state.policy.rules, before.policy.rules);
    assert!(!Arc::ptr_eq(&result.state.commands, &before.commands));
    assert_eq!(
        h.bodies()
            .iter()
            .filter(
                |body| matches!(body,RecordBody::Policy(policy) if policy.from_answer.is_some())
            )
            .count(),
        1
    );
}

#[test]
fn only_an_equal_repository_rule_without_decline_can_seed_the_next_consumer() {
    for (repository, global, declined, expected) in [
        (Some(RULE), None, None, Some(0)),
        (None, Some(RULE), None, None),
        (
            Some("version=1\n[[rule]]\nname='other'\nexecutable='/other'\neffect='write'"),
            Some(RULE),
            None,
            None,
        ),
        (None, None, None, None),
        (Some(RULE), None, Some(GrantDecline::NoRoom), None),
    ] {
        let mut h = harness(vec![]);
        let stored = declined.map_or(Stored::Stored, Stored::Declined);
        let source = Source::new(
            &h.fs,
            Ok(stored),
            vec![Ok(ready(loaded(repository, global)))],
        );
        attach(&mut h, &source);
        let (_, answer) = pending_rule(&mut h.session, proposal());
        let result =
            closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
        assert_eq!(result.rule.map(|reference| reference.index), expected);
        assert_eq!(result.declined, declined);
        assert_eq!(
            result.state.commands.repository_allows().len(),
            usize::from(repository.is_some())
        );
        no_execution(&h);
    }
}

#[test]
fn repository_equality_retains_the_absolute_index_after_an_unrelated_row() {
    let mut h = harness(vec![]);
    let repository = format!(
        "{}\n[[rule]]\nname='selected'\nexecutable='/native'\neffect='write'",
        RULE.replace("selected", "other")
            .replace("/native", "/other")
    );
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![Ok(ready(loaded(Some(&repository), Some(RULE))))],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let result =
        closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
    assert_eq!(result.rule.unwrap().index, 1);
    assert_eq!(result.state.commands.repository_allows().len(), 2);
    assert_eq!(result.state.commands.allows().len(), 3);
    no_execution(&h);
}
