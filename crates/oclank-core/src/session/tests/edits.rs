//! Offered edit tools under a mode that allows edits: the offering, the
//! live check before anything is published, failures before any decision,
//! the launch boundary under the worktree lock, the durable intent before
//! the install, and how an install ends. This file holds the scripted
//! backend and the helpers the tests share.

use std::sync::mpsc as std_mpsc;

use tokio::sync::mpsc;

use super::reads::{bodies_of, offered, op_records, ops, outcome, result_text, submission};
use super::*;
use crate::frontend::Command;
use crate::permissions::{FileRestrictions, Spelling, SpellingRole};
use crate::record::{
    AfterImage, Decision, DenyReason, EditClass, ErrorClass, Mode, Op, PermissionDecided,
    PolicyDenial, Preimage, Spill, ToolIntent, ToolOutcome, ToolStatus, Touched,
};
use crate::tools::{
    Change, InstallFailure, LockFailure, Preparation, PreparedChange, PreparedWrite, Stop, Target,
    WorktreeLock, WriteBackend, WriteCall, WriteFailure, WriteTool,
};
use fake::Scripted;

mod admission;
mod approval;
mod baseline;
mod launch;
mod refresh;

/// What a scripted preparation finds.
enum Script {
    Denied(PolicyDenial),
    Failed(WriteFailure),
    Ready(Change),
}

type Prepare = dyn Fn(&WriteCall, &Stop) -> (Vec<Spelling>, Script) + Send + Sync;
type Lock = dyn Fn(&Stop) -> Result<(), LockFailure> + Send + Sync;
type Revalidate = dyn Fn(&Stop) -> Result<(), WriteFailure> + Send + Sync;
type Install = dyn Fn(&Stop) -> Result<String, InstallFailure> + Send + Sync;

/// A write backend whose every step a test scripts, logging each one.
struct Writes {
    prepare: Box<Prepare>,
    lock: Box<Lock>,
    revalidate: Arc<Revalidate>,
    install: Arc<Install>,
    /// What an existing target holds when it is revalidated, by the hash
    /// its preimage records.
    preimages: Arc<HashMap<ContentHash, Vec<u8>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Writes {
    /// Prepares the edit of [`change`], takes the lock at once, and installs.
    fn plain() -> Self {
        Self {
            prepare: Box::new(|call, _| (spellings(call.path()), Script::Ready(change()))),
            lock: Box::new(|_| Ok(())),
            revalidate: Arc::new(|_| Ok(())),
            install: Arc::new(|_| {
                Ok("Applied edit to src/lib.rs: 1 lines removed, 1 lines added.".to_owned())
            }),
            preimages: Arc::new(HashMap::from([(
                ContentHash::of(b"before"),
                b"before".to_vec(),
            )])),
            log: Arc::default(),
        }
    }

    /// Has an existing target whose preimage is `bytes` hold them when it
    /// is revalidated.
    fn holding(self, bytes: &[u8]) -> Self {
        let mut preimages = (*self.preimages).clone();
        preimages.insert(ContentHash::of(bytes), bytes.to_vec());
        Self {
            preimages: Arc::new(preimages),
            ..self
        }
    }

    fn preparing(
        self,
        prepare: impl Fn(&WriteCall, &Stop) -> (Vec<Spelling>, Script) + Send + Sync + 'static,
    ) -> Self {
        Self {
            prepare: Box::new(prepare),
            ..self
        }
    }

    fn locking(
        self,
        lock: impl Fn(&Stop) -> Result<(), LockFailure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lock: Box::new(lock),
            ..self
        }
    }

    fn revalidating(
        self,
        revalidate: impl Fn(&Stop) -> Result<(), WriteFailure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            revalidate: Arc::new(revalidate),
            ..self
        }
    }

    fn installing(
        self,
        install: impl Fn(&Stop) -> Result<String, InstallFailure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            install: Arc::new(install),
            ..self
        }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn push(&self, entry: &str) {
        self.log.lock().unwrap().push(entry.to_owned());
    }
}

impl WriteBackend for Writes {
    fn implements(&self, _: WriteTool) -> bool {
        true
    }

    fn prepare(
        &self,
        call: &WriteCall,
        restrictions: &FileRestrictions,
        stop: &Stop,
    ) -> PreparedWrite {
        self.push(&format!("prepare {}", call.path()));
        let (spellings, script) = (self.prepare)(call, stop);
        if let Some(denial) = spellings
            .iter()
            .find_map(|spelling| restrictions.denial(spelling))
        {
            self.push(&format!("restricted {denial:?}"));
        }
        let preparation = match script {
            Script::Denied(denial) => Preparation::Denied(denial),
            Script::Failed(failure) => Preparation::Failed(failure),
            Script::Ready(change) => Preparation::Ready(Box::new(Prepared {
                change,
                revalidate: Arc::clone(&self.revalidate),
                install: Arc::clone(&self.install),
                preimages: Arc::clone(&self.preimages),
                log: Arc::clone(&self.log),
            })),
        };
        PreparedWrite {
            spellings,
            preparation,
        }
    }

    fn lock(&self, stop: &Stop) -> Result<WorktreeLock, LockFailure> {
        self.push("lock");
        (self.lock)(stop)?;
        Ok(WorktreeLock::new(Box::new(Unlocks(Arc::clone(&self.log)))))
    }
}

/// Logs the lock's release.
struct Unlocks(Arc<Mutex<Vec<String>>>);

impl Drop for Unlocks {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("unlock".to_owned());
    }
}

struct Prepared {
    change: Change,
    revalidate: Arc<Revalidate>,
    install: Arc<Install>,
    preimages: Arc<HashMap<ContentHash, Vec<u8>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl PreparedChange for Prepared {
    fn change(&self) -> &Change {
        &self.change
    }

    fn revalidate(&mut self, stop: &Stop) -> Result<Option<Vec<u8>>, WriteFailure> {
        self.log.lock().unwrap().push("revalidate".to_owned());
        (self.revalidate)(stop)?;
        Ok(self
            .change
            .preimage()
            .map(|preimage| self.preimages[&preimage.hash].clone()))
    }

    fn install(self: Box<Self>, stop: &Stop) -> Result<String, InstallFailure> {
        self.log.lock().unwrap().push("install".to_owned());
        (self.install)(stop)
    }
}

/// The one spelling of a plain relative path.
fn spellings(path: &str) -> Vec<Spelling> {
    let names = path
        .split('/')
        .map(|name| name.as_bytes().to_vec())
        .collect();
    vec![Spelling::new(names, SpellingRole::Replaced).unwrap()]
}

/// The edit of `src/lib.rs` from `before` to `after`, as a regular file.
fn change() -> Change {
    Change {
        target: Target::Existing(Preimage {
            path: "src/lib.rs".to_owned(),
            hash: ContentHash::of(b"before"),
            mode: Some(Mode::Regular),
        }),
        after: AfterImage {
            hash: ContentHash::of(b"after"),
            mode: Mode::Regular,
        },
        display: "edit src/lib.rs\n-before\n+after\n".to_owned(),
    }
}

/// An edit call of `path`.
fn edit(id: &str, path: &str) -> (String, String, String) {
    (
        id.to_owned(),
        "edit".to_owned(),
        json!({"path": path, "old_string": "before", "new_string": "after"}).to_string(),
    )
}

/// A model output of `calls`, given as `(id, name, arguments)`.
fn outputs(calls: &[(String, String, String)]) -> Vec<Scripted> {
    let calls: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|(id, name, args)| (id.as_str(), name.as_str(), args.as_str()))
        .collect();
    fake::calls(&calls)
}

/// A session under `mode` on `fs` whose edits run on `writes`, with what
/// it emits and a way for a test to publish policies.
struct Edits {
    fs: SimFs,
    provider: Arc<FakeProvider>,
    events: Arc<Mutex<Vec<Event>>>,
    session: Session,
    publish: std_mpsc::Sender<Policy>,
    /// The token [`Edits::turn`] runs under.
    cancel: CancellationToken,
    /// Set to cancel the turn as the first intent is written.
    cancel_at_intent: Arc<std::sync::atomic::AtomicBool>,
    /// Shown every record as it is written, as a front-end sees it.
    hook: Arc<Mutex<Option<Hook>>>,
    /// Where the hook's commands go, once the session runs interactively.
    front: Arc<Mutex<Option<mpsc::Sender<Command>>>>,
}

/// A scripted front-end: sees each record and may send commands.
type Hook = Box<dyn FnMut(&RecordBody, &mpsc::Sender<Command>) + Send>;

impl Edits {
    fn new(mode: PermissionMode, responses: Vec<Vec<Scripted>>, writes: Arc<Writes>) -> Self {
        Self::with_policy(Policy { mode, ..policy() }, responses, writes)
    }

    fn with_policy(policy: Policy, responses: Vec<Vec<Scripted>>, writes: Arc<Writes>) -> Self {
        Self::with_mode_cap(policy, PermissionMode::FullAuto, responses, writes)
    }

    fn with_mode_cap(
        policy: Policy,
        max_mode: PermissionMode,
        responses: Vec<Vec<Scripted>>,
        writes: Arc<Writes>,
    ) -> Self {
        let fs = SimFs::new();
        let provider = Arc::new(FakeProvider::new(responses));
        let mut setup = setup(Arc::clone(&provider), &PLAIN);
        setup.policy = policy;
        setup.max_mode = max_mode;
        setup.writes = Some(writes);
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let cancel = CancellationToken::new();
        let cancel_at_intent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook: Arc<Mutex<Option<Hook>>> = Arc::default();
        let front: Arc<Mutex<Option<mpsc::Sender<Command>>>> = Arc::default();
        let (sink, turn, at_intent, seen, sender) = (
            Arc::clone(&events),
            cancel.clone(),
            Arc::clone(&cancel_at_intent),
            Arc::clone(&hook),
            Arc::clone(&front),
        );
        let mut session = Session::start(
            writer(&fs),
            setup,
            Box::new(move |event| {
                let intent = matches!(
                    &event.kind,
                    EventKind::Record(appended)
                        if matches!(appended.record.body, RecordBody::ToolIntent(_))
                );
                if intent && at_intent.load(std::sync::atomic::Ordering::SeqCst) {
                    turn.cancel();
                }
                if let (EventKind::Record(appended), Some(hook), Some(sender)) = (
                    &event.kind,
                    seen.lock().unwrap().as_mut(),
                    sender.lock().unwrap().as_ref(),
                ) {
                    hook(&appended.record.body, sender);
                }
                sink.lock().unwrap().push(event);
            }),
        )
        .unwrap();
        let (publish, publications) = std_mpsc::channel();
        session.publications = Some(publications);
        Self {
            fs,
            provider,
            events,
            session,
            publish,
            cancel,
            cancel_at_intent,
            hook,
            front,
        }
    }

    /// Runs one turn on "go" and returns the file's records.
    fn turn(mut self) -> (Self, Vec<RecordBody>) {
        self.session
            .submit("go".to_owned(), InputSource::ExecArg)
            .unwrap();
        block_on(self.session.run_turn(&self.cancel)).unwrap();
        let bodies = bodies_of(&self.fs);
        (self, bodies)
    }

    /// Runs the session headless on `commands` until its input ends.
    fn run(self, commands: Receiver<Command>) -> (SimFs, Arc<Mutex<Vec<Event>>>, Vec<RecordBody>) {
        let Self {
            fs,
            events,
            mut session,
            ..
        } = self;
        session
            .submit("go".to_owned(), InputSource::ExecArg)
            .unwrap();
        block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
        let bodies = bodies_of(&fs);
        (fs, events, bodies)
    }

    /// Runs the session interactively on "go" with `front` as its
    /// front-end, quitting once `turns` turns have finished.
    fn interactive(
        self,
        turns: u32,
        front: impl FnMut(&RecordBody, &mpsc::Sender<Command>) + Send + 'static,
    ) -> (SimFs, Arc<Mutex<Vec<Event>>>, Vec<RecordBody>) {
        self.interactive_until(turns, CancellationToken::new(), front)
    }

    /// As [`Edits::interactive`], with `quit` as the session's quit token.
    fn interactive_until(
        self,
        turns: u32,
        quit: CancellationToken,
        mut front: impl FnMut(&RecordBody, &mpsc::Sender<Command>) + Send + 'static,
    ) -> (SimFs, Arc<Mutex<Vec<Event>>>, Vec<RecordBody>) {
        let (sender, commands) = mpsc::channel(64);
        *self.front.lock().unwrap() = Some(sender);
        let mut finished = 0;
        *self.hook.lock().unwrap() = Some(Box::new(move |body, sender| {
            front(body, sender);
            if matches!(body, RecordBody::TurnFinished(_)) {
                finished += 1;
                if finished == turns {
                    sender.try_send(Command::Quit).unwrap();
                }
            }
        }));
        let Self {
            fs,
            events,
            mut session,
            ..
        } = self;
        session.submit("go".to_owned(), InputSource::Tui).unwrap();
        block_on(session.run(commands, Ending::Interactive, quit)).unwrap();
        let bodies = bodies_of(&fs);
        (fs, events, bodies)
    }

    /// The change displays the session emitted, by op.
    fn displays(&self) -> Vec<(Op, String)> {
        displays(&self.events)
    }
}

fn displays(events: &Mutex<Vec<Event>>) -> Vec<(Op, String)> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Change { op, display } => Some((*op, display.clone())),
            _ => None,
        })
        .collect()
}

/// A policy like the session's with `exclusion` configured, as a reloaded
/// source would publish it.
fn excluding(mode: PermissionMode, exclusion: &str) -> Policy {
    Policy {
        mode,
        secret_exclusions: Some(crate::permissions::SecretExclusions::new([exclusion
            .parse()
            .unwrap()])),
        source: ConfigSource::Command,
        ..policy()
    }
}

fn decisions<'a>(records: &[&'a RecordBody]) -> Vec<&'a PermissionDecided> {
    records
        .iter()
        .filter_map(|body| match body {
            RecordBody::PermissionDecided(decided) => Some(decided),
            _ => None,
        })
        .collect()
}

fn intents<'a>(records: &[&'a RecordBody]) -> Vec<&'a ToolIntent> {
    records
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolIntent(intent) => Some(intent),
            _ => None,
        })
        .collect()
}

/// The seq of the latest `policy` record.
fn latest_policy(fs: &SimFs) -> Seq {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap())
        .filter(|record| matches!(record.body, RecordBody::Policy(_)))
        .map(|record| record.seq)
        .next_back()
        .unwrap()
}

#[test]
fn edit_offering_follows_the_mode() {
    for (mode, expected) in [
        (PermissionMode::AutoEdit, vec!["edit", "write"]),
        (PermissionMode::FullAuto, vec!["edit", "write"]),
        (PermissionMode::Ask, vec!["edit", "write"]),
        (PermissionMode::ReadOnly, vec![]),
    ] {
        let (edits, bodies) =
            Edits::new(mode, vec![reply("done")], Arc::new(Writes::plain())).turn();
        assert_eq!(offered(&bodies), [expected.as_slice()], "{mode:?}");
        let names: Vec<_> = edits.provider.requests()[0]
            .tools
            .iter()
            .map(|spec| spec.name.clone())
            .collect();
        assert_eq!(names, expected);
    }
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.policy.mode = PermissionMode::AutoEdit;
    setup.reads = Some(reads::Backend::plain() as Arc<dyn ReadBackend>);
    setup.writes = Some(Arc::new(Writes::plain()));
    let mut session = Session::start(writer(&fs), setup, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(
        offered(&bodies_of(&fs)),
        [["edit", "grep", "list", "read", "write"]],
        "read and edit tools together, by name bytes"
    );
}
