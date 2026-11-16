//! Real private store/closure prefixes reopen through the actual terminal entry on the same files.

use super::*;
use crate::fixture::Scratch;
use crate::store::FileSystem;
use oclank_core::permissions::{ParsedAllowRule, builtin_policy};
use oclank_core::record::{
    ContentHash, Effects, Layout, NewSession, PermissionMode, Record, RecordBody, Rule, SessionId,
    Writer,
};
use oclank_core::session::test_support::grants::{self, Stage};
use oclank_core::session::{Ending, RunCompletion, Session};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

mod terminal;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Answer,
    BeforeStore,
    AfterStore,
    BeforeLoad,
    Closed,
    GlobalOnly,
}

struct Source {
    inner: Sources,
    mode: Mode,
    stores: AtomicUsize,
    loads: AtomicUsize,
    repository: PathBuf,
    global: PathBuf,
    text: String,
}
impl PolicySource for Source {
    fn attempt(&self, request: Request) -> SourceFuture {
        self.loads.fetch_add(1, Ordering::SeqCst);
        if self.mode == Mode::BeforeLoad {
            return Box::pin(async { Err(SourceError::Load("fixture load fault".into())) });
        }
        self.inner.attempt(request)
    }
    fn store(&self, request: GrantRequest) -> StoreFuture {
        self.stores.fetch_add(1, Ordering::SeqCst);
        if self.mode == Mode::BeforeStore {
            return Box::pin(async { Err(SourceError::Load("fixture store fault".into())) });
        }
        let future = self.inner.store(request);
        let mode = self.mode;
        let repository = self.repository.clone();
        let global = self.global.clone();
        let text = self.text.clone();
        Box::pin(async move {
            let stored = future.await?;
            assert_eq!(stored, oclank_core::record::Stored::Stored);
            if mode == Mode::AfterStore {
                return Err(SourceError::Load(
                    "fixture fault after durable store".into(),
                ));
            }
            if mode == Mode::GlobalOnly {
                fs::write(repository, b"version=1\n").unwrap();
                fs::write(global, text).unwrap();
            }
            Ok(stored)
        })
    }
}

#[test]
fn actual_answer_store_and_closure_prefixes_recover_exactly_once() {
    for mode in [Mode::Answer, Mode::AfterStore, Mode::Closed] {
        run(mode);
    }
}
#[test]
fn actual_private_store_and_load_failures_hold_then_recover_on_the_same_files() {
    for mode in [Mode::BeforeStore, Mode::BeforeLoad] {
        run(mode);
    }
}
#[test]
fn actual_closing_load_retains_global_equality_without_repository_grant_evidence() {
    run(Mode::GlobalOnly);
}

fn run(mode: Mode) {
    let scratch = Scratch::created_in(Path::new("/var/tmp"), "live-grant-transaction");
    let root = fs::canonicalize(&scratch).unwrap();
    let work = root.join("work");
    let data = root.join("data");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&data).unwrap();
    let id = SessionId::generate();
    let layout = Layout::new(data.join("sessions").join(id.to_string()));
    let redactor = Arc::new(Redactor::new());
    let effects: Arc<dyn Effects> = Arc::new(FileSystem);
    let writer = Writer::create(
        Arc::clone(&effects),
        Arc::clone(&redactor),
        layout.clone(),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    let canonical = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let parsed = ParsedAllowRule::decode(
        json!({"name":"grant-fixture","executable":canonical.to_str().unwrap(),"effect":"write"})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    let rule = Rule(parsed.fields().clone());
    let source = Arc::new(Source {
        inner: Sources::new(
            data.clone(),
            Binding::Plain(work.to_str().unwrap().into()),
            Arc::clone(&redactor),
        ),
        mode,
        stores: AtomicUsize::new(0),
        loads: AtomicUsize::new(0),
        repository: data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(work.to_str().unwrap().as_bytes()).as_str()
        )),
        global: data.join("rules/global.toml"),
        text: format!(
            "version=1\n[[rule]]\nname='grant-fixture'\nexecutable={:?}\neffect='write'\n",
            canonical.to_str().unwrap()
        ),
    });
    let connection = crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    let mut setup = crate::launch::fixture_setup(
        connection,
        builtin_policy(PermissionMode::Ask, crate::launch::sandbox()),
    );
    setup.sources = Some(source.clone());
    let session = Session::start(writer, setup, Box::new(|_| {})).unwrap();
    let (session, answer, reference) = crate::launch::runtime()
        .unwrap()
        .block_on(grants::prepare(
            session,
            rule,
            if mode == Mode::Answer {
                Stage::AnswerOnly
            } else {
                Stage::Commit
            },
        ))
        .unwrap();
    verify_prefix(&source, &layout, answer, reference, mode);
    if matches!(
        mode,
        Mode::BeforeStore | Mode::AfterStore | Mode::BeforeLoad
    ) {
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        drop(sender);
        assert_eq!(
            crate::launch::runtime()
                .unwrap()
                .block_on(session.run(
                    receiver,
                    Ending::Exec,
                    tokio_util::sync::CancellationToken::new()
                ))
                .unwrap(),
            RunCompletion::NeedsReopen(id)
        );
    } else {
        drop(session);
    }
    verify_recovery(&root, &work, &data, id, &layout, answer);
}

fn verify_recovery(
    root: &Path,
    work: &Path,
    data: &Path,
    id: SessionId,
    layout: &Layout,
    answer: oclank_core::record::Seq,
) {
    terminal::reopen(root, work, data, id);
    let first = read(layout);
    assert_eq!(first.iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key|key.seq==answer))).count(),1);
    assert_eq!(first.iter().filter(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.status==oclank_core::record::ToolStatus::NotExecuted && outcome.reason==Some(oclank_core::record::DenyReason::Resumed))).count(),1);
    assert!(first.iter().any(|record|matches!(&record.body,RecordBody::UserInput(input) if input.text=="queued grant input" && input.state==oclank_core::record::InputState::Queued)));
    assert!(!first.iter().any(|record| matches!(
        record.body,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
    terminal::reopen(root, work, data, id);
    let second = read(layout);
    assert_eq!(second.iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).count(),1);
    assert_eq!(
        second
            .iter()
            .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
            .count(),
        1
    );
}

fn verify_prefix(
    source: &Source,
    layout: &Layout,
    answer: oclank_core::record::Seq,
    reference: Option<oclank_core::record::RuleRef>,
    mode: Mode,
) {
    let records = read(layout);
    let closed = matches!(mode, Mode::Closed | Mode::GlobalOnly);
    assert_eq!(
        source.stores.load(Ordering::SeqCst),
        usize::from(mode != Mode::Answer)
    );
    assert_eq!(
        source.loads.load(Ordering::SeqCst),
        usize::from(matches!(
            mode,
            Mode::BeforeLoad | Mode::Closed | Mode::GlobalOnly
        ))
    );
    assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key|key.seq==answer))).count(),usize::from(closed));
    assert_eq!(reference.is_some(), mode == Mode::Closed);
    assert!(!records.iter().any(|record| matches!(
        record.body,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_) | RecordBody::ToolOutcome(_)
    )));
    assert_eq!(
        source.repository.exists(),
        !matches!(mode, Mode::Answer | Mode::BeforeStore)
    );
}
fn read(layout: &Layout) -> Vec<Record> {
    let text = fs::read_to_string(layout.segment(1)).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
