//! Source reloads publish whole policies, retain no-op provenance and serialize native ownership.

use std::collections::VecDeque;
use std::task::{Context, Poll};

use tokio::sync::{mpsc, oneshot};

use super::*;
use crate::frontend::{Command, PermissionEvent};
use crate::permissions::SecretExclusions;
use crate::permissions::source_load::{
    Activity, Attempt, Change, Current, CurrentChange, Loaded, PolicySource, Question, Ready,
    Relaxation, Request, Restrictions, SourceError, SourceFuture,
};
use crate::record::{Effects, LockAttempt};
use crate::session::tests::files::{bodies_of, submission};

pub(super) struct Script {
    replies: Mutex<VecDeque<Result<Attempt, SourceError>>>,
    requests: Mutex<Vec<Request>>,
}
impl Script {
    pub(super) fn new(replies: Vec<Result<Attempt, SourceError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        })
    }
}
impl PolicySource for Script {
    fn attempt(&self, request: Request) -> SourceFuture {
        self.requests.lock().unwrap().push(request);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unscripted load");
        Box::pin(async move {
            let mut yielded = false;
            std::future::poll_fn(move |cx| {
                if yielded {
                    Poll::Ready(())
                } else {
                    yielded = true;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            })
            .await;
            reply
        })
    }
}

pub(super) fn ready(policy: Policy, max_mode: PermissionMode) -> Attempt {
    Attempt::Ready(Ready {
        loaded: Loaded {
            commands: crate::permissions::CommandRules::default(),
            policy,
            max_mode,
            diagnostics: Vec::new(),
        },
        deferred: None,
    })
}

fn with_sources(fs: &SimFs, source: Arc<dyn PolicySource>) -> Session {
    let mut config = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    config.sources = Some(source);
    Session::start(writer(fs), config, Box::new(|_| {})).unwrap()
}

#[test]
fn no_op_updates_cap_and_preserves_the_durable_policy_and_lowering_notice() {
    let fs = SimFs::new();
    let mut candidate = policy();
    candidate.source = ConfigSource::RulesFile;
    let source = Script::new(vec![Ok(ready(candidate, PermissionMode::Ask))]);
    let mut session = with_sources(&fs, source.clone());
    let initial = session.live.seq;
    let mut durable = (*session.live.policy).clone();
    durable.lowered_from = Some(PermissionMode::FullAuto);
    session.publish_policy(durable.clone()).unwrap();
    let latest = session.live.seq;
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert_ne!(initial, latest);
    assert_eq!(session.live.seq, latest);
    assert_eq!(*session.live.policy, durable);
    assert_eq!(session.max_mode, PermissionMode::Ask);
    assert_eq!(source.requests.lock().unwrap().len(), 1);
}

#[test]
fn fresh_policy_is_whole_and_cap_raises_never_raise_the_selected_mode() {
    let fs = SimFs::new();
    let mut candidate = policy();
    candidate.protected_paths.push("new-protection".into());
    candidate.secret_exclusions = Some(SecretExclusions::new(["private/**".parse().unwrap()]));
    candidate.source = ConfigSource::RulesFile;
    let source = Script::new(vec![Ok(ready(candidate.clone(), PermissionMode::FullAuto))]);
    let mut session = with_sources(&fs, source);
    session.max_mode = PermissionMode::Ask;
    let old = session.live.seq;
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert!(session.live.seq > old);
    assert_eq!(*session.live.policy, candidate);
    assert_eq!(session.live.policy.mode, PermissionMode::Ask);
    assert_eq!(session.max_mode, PermissionMode::FullAuto);
}

#[test]
fn exec_channel_end_finishes_pending_source_work_before_exec_done() {
    let fs = SimFs::new();
    let source = Script::new(vec![Ok(ready(policy(), PermissionMode::Ask))]);
    let session = with_sources(&fs, source.clone());
    let (sender, commands) = mpsc::channel(4);
    sender.try_send(Command::ReloadPermissions).unwrap();
    drop(sender);
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 1);
    assert!(
        matches!(bodies_of(&fs).last(), Some(RecordBody::Shutdown(shutdown)) if shutdown.reason == crate::record::ShutdownReason::ExecDone)
    );
}

struct HeldSource {
    receiver: Mutex<Option<oneshot::Receiver<Result<Attempt, SourceError>>>>,
    fs: SimFs,
    dropped: Arc<Mutex<bool>>,
}
struct HeldFuture {
    receiver: oneshot::Receiver<Result<Attempt, SourceError>>,
    fs: SimFs,
    dropped: Arc<Mutex<bool>>,
}
impl PolicySource for HeldSource {
    fn attempt(&self, _: Request) -> SourceFuture {
        Box::pin(HeldFuture {
            receiver: self.receiver.lock().unwrap().take().unwrap(),
            fs: self.fs.clone(),
            dropped: Arc::clone(&self.dropped),
        })
    }
}
impl Future for HeldFuture {
    type Output = Result<Attempt, SourceError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.receiver)
            .poll(cx)
            .map(|result| result.unwrap())
    }
}
impl Drop for HeldFuture {
    fn drop(&mut self) {
        let lock = Layout::new(PathBuf::from("/data/sessions/s")).lock();
        assert!(
            matches!(
                self.fs.try_lock(&lock, "probe").unwrap(),
                LockAttempt::Busy { .. }
            ),
            "writer ownership ended before source drop"
        );
        *self.dropped.lock().unwrap() = true;
    }
}

#[test]
fn pending_future_drops_before_the_session_writer_unlocks() {
    for exit in 0..3 {
        let fs = SimFs::new();
        let (_sender, receiver) = oneshot::channel();
        let dropped = Arc::new(Mutex::new(false));
        let source = Arc::new(HeldSource {
            receiver: Mutex::new(Some(receiver)),
            fs: fs.clone(),
            dropped: Arc::clone(&dropped),
        });
        let mut session = with_sources(&fs, source);
        session.reload_permissions().unwrap();
        match exit {
            0 => drop(session),
            1 | 2 => {
                let (sender, commands) = mpsc::channel(4);
                if exit == 1 {
                    sender.try_send(Command::Quit).unwrap();
                } else {
                    fs.plan(0, crate::record::sim::Fault::Fail);
                    sender
                        .try_send(Command::Submit(submission("fails to append")))
                        .unwrap();
                }
                drop(sender);
                let result =
                    block_on(session.run(commands, Ending::Interactive, CancellationToken::new()));
                assert_eq!(result.is_err(), exit == 2);
            }
            _ => unreachable!(),
        }
        assert!(*dropped.lock().unwrap());
        let lock = Layout::new(PathBuf::from("/data/sessions/s")).lock();
        assert!(matches!(
            fs.try_lock(&lock, "after").unwrap(),
            LockAttempt::Held(_)
        ));
    }
}

fn excluded(patterns: &[&str]) -> SecretExclusions {
    SecretExclusions::new(patterns.iter().map(|pattern| pattern.parse().unwrap()))
}

pub(super) fn comparison(current: &Policy, target: &[&str], activity: Activity) -> Question {
    let restrictions = Restrictions::from_source(None);
    Question {
        current: CurrentChange::new(
            Some(Current {
                policy: current,
                max_mode: Some(PermissionMode::FullAuto),
            }),
            &policy(),
            PermissionMode::FullAuto,
            excluded(target),
        ),
        project: Change {
            loss: Relaxation::between(&restrictions, &restrictions),
            target: restrictions,
        },
        exclusions_acknowledged: false,
        activity,
    }
}

mod questions;

mod control;

mod deferred;

#[test]
fn unavailable_sources_complete_frontend_progress_while_refusing_the_command() {
    let fs = SimFs::new();
    let config = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    let progress: Arc<Mutex<Vec<PermissionEvent>>> = Arc::default();
    let seen = Arc::clone(&progress);
    let mut session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| {
            if let EventKind::Permissions(event) = event.kind {
                seen.lock().unwrap().push(event);
            }
        }),
    )
    .unwrap();
    session.reload_permissions().unwrap();
    assert!(
        progress
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PermissionEvent::Stopped { .. }))
    );
    assert!(
        bodies_of(&fs)
            .iter()
            .any(|b| matches!(b, RecordBody::Error(e) if e.class == "unsupported"))
    );
}

mod acknowledgement;

mod ownership;

mod grant;

#[test]
fn equal_policy_settings_replace_the_compiled_source_companion_without_a_record() {
    use crate::permissions::{CommandRules, LiteralProjection, SourceEnvelope, SourceKind};
    let source = |active| {
        let redactor = Redactor::new();
        SourceEnvelope::parse(
            SourceKind::Global,
            Some(b"version=1\n[[deny]]\nname='native'\nexecutable='/native'"),
        )
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(if active {
                LiteralProjection::Present(literal.as_str().to_owned())
            } else {
                LiteralProjection::Absent
            })
        })
        .unwrap()
    };
    let absent = source(false);
    let present = source(true);
    let mut policy = policy();
    policy.deny_rules.extend(absent.deny.clone());
    let commands = CommandRules::from_sources(Some(&present), None, None).unwrap();
    let reply = Attempt::Ready(Ready {
        loaded: Loaded {
            policy: policy.clone(),
            commands,
            max_mode: PermissionMode::FullAuto,
            diagnostics: vec![],
        },
        deferred: None,
    });
    let fs = SimFs::new();
    let mut config = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    config.policy = policy;
    config.commands = CommandRules::from_sources(Some(&absent), None, None).unwrap();
    config.sources = Some(Script::new(vec![Ok(reply)]));
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    let before = session.live.seq;
    assert!(session.live.commands.denies()[0].selector.is_none());
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert_eq!(session.live.seq, before);
    assert_eq!(
        session.live.commands.denies()[0]
            .selector
            .as_ref()
            .unwrap()
            .as_str(),
        "/native"
    );
    assert_eq!(
        session
            .records
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Policy(_)))
            .count(),
        1
    );
}
