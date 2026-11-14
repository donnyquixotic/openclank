//! Isolated ordinary session plus real interface; cuts occur only at actual durable record boundaries.
use super::*;
mod buffered;
use crate::policy_sources::asynchronous::Sources;
use oclank_core::permissions::source_load::{
    GrantRequest, PolicySource, Request, SourceError, SourceFuture, StoreFuture,
};
use std::sync::{Mutex, mpsc};

struct Source {
    inner: Arc<Sources>,
    root: PathBuf,
    buffered: bool,
    fail_after_store: bool,
    restriction: Option<(PathBuf, &'static str)>,
}
impl PolicySource for Source {
    fn attempt(&self, request: Request) -> SourceFuture {
        self.inner.attempt(request)
    }
    fn store(&self, request: GrantRequest) -> StoreFuture {
        fs::write(self.root.join("store-called"), b"called").unwrap();
        let inner = Arc::clone(&self.inner);
        let gate = self.buffered.then(|| self.root.join("fresh-acceptance"));
        let fail = self.fail_after_store;
        let restriction = self.restriction.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !gate.exists() {
                    assert!(Instant::now() < deadline, "fresh acceptance gate");
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            let result = inner.store(request).await?;
            if let Some((path, text)) = restriction {
                fs::write(path, text).unwrap();
            }
            if fail {
                Err(SourceError::Load(
                    "fixture failure after durable rule storage".into(),
                ))
            } else {
                Ok(result)
            }
        })
    }
}
const PROTECT: &str = "version=1\nprotected_paths=['result']\n";
const DENY: &str = "version=1\n[[deny]]\nname='new-deny'\nexecutable='/usr/bin/touch'\n";

fn setup(root: &Path, case: &str) -> (oclank_core::session::Setup, Arc<Redactor>) {
    let work = root.join("work");
    let data = root.join("data");
    let mut connection =
        crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    let redactor = Arc::clone(&connection.redactor);
    let args =
        serde_json::from_value(serde_json::json!({"argv":["/bin/touch","result"],"timeout_s":5}))
            .unwrap();
    connection.provider = Arc::new(Script {
        inner: Arc::clone(&connection.provider),
        replies: Mutex::new(responses(&args)),
        requests: Mutex::new(vec![]),
    });
    let mut setup = crate::launch::fixture_setup(
        connection,
        oclank_core::permissions::builtin_policy(PermissionMode::Ask, crate::launch::sandbox()),
    );
    if case.starts_with("buffered-source") {
        setup.policy.protected_paths.push("kept".into());
        fs::write(
            work.join(".oclank/config.toml"),
            "version=1\nprotected_paths=['kept']\n",
        )
        .unwrap();
    }
    setup.shell = Some(native_backend(root, &work, &data, &binary(), "always"));
    let restriction = match case {
        "protect-creating" => Some(PROTECT),
        "deny-creating" => Some(DENY),
        "buffered-source" | "buffered-source-close" => Some("version=1\n"),
        _ => None,
    }
    .map(|text| (work.join(".oclank/config.toml"), text));
    setup.sources = Some(Arc::new(Source {
        root: root.into(),
        buffered: case.starts_with("buffered"),
        inner: Arc::new(Sources::new(
            data,
            Binding::Plain(work.to_str().unwrap().into()),
            Arc::clone(&redactor),
        )),
        fail_after_store: case == "stored",
        restriction,
    }));
    (setup, redactor)
}
fn writer(root: &Path, redactor: Arc<Redactor>) -> Writer {
    let work = root.join("work");
    let id = SessionId::generate();
    fs::write(root.join("id"), id.to_string()).unwrap();
    Writer::create(
        Arc::new(crate::store::FileSystem),
        redactor,
        Layout::new(root.join("data/sessions").join(id.to_string())),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap()
}

#[expect(
    clippy::exit,
    reason = "The isolated process cuts immediately after an actual durable record"
)]
fn events(
    root: &Path,
    case: &str,
    front: tokio::sync::mpsc::Sender<Command>,
    sink: mpsc::Sender<oclank_core::frontend::Event>,
) -> oclank_core::session::EventSink {
    let mut creating = None;
    let case = case.to_owned();
    let project = root.join("work/.oclank/config.toml");
    let root = root.to_owned();
    let mut reloaded = false;
    Box::new(move |event| {
        shell_events(&event, &mut creating, &case, &front);
        if let EventKind::Record(appended) = &event.kind {
            if case == "answer"
                && matches!(&appended.record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)
            {
                std::process::exit(0);
            }
            if case == "cancel-after-answer"
                && matches!(&appended.record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)
            {
                front.try_send(Command::Cancel).unwrap();
            }
            if case == "closed"
                && matches!(&appended.record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())
            {
                std::process::exit(0);
            }
            if !reloaded
                && case.ends_with("launch")
                && matches!(&appended.record.body,RecordBody::PermissionDecided(decision) if decision.decision==Decision::Allow)
            {
                reloaded = true;
                fs::write(
                    &project,
                    if case == "protect-launch" {
                        PROTECT
                    } else {
                        DENY
                    },
                )
                .unwrap();
                front.try_send(Command::ReloadPermissions).unwrap();
            }
            if case != "stored" && matches!(appended.record.body, RecordBody::TurnFinished(_)) {
                front.try_send(Command::Quit).unwrap();
            }
        }
        let gate = buffered::before_event(&root, &case, &event);
        sink.send(event).ok();
        buffered::after_event(&root, gate);
    })
}

/// Queues input during approval and safely denies unapproved later operations.
fn shell_events(
    event: &oclank_core::frontend::Event,
    creating: &mut Option<oclank_core::record::Op>,
    case: &str,
    front: &tokio::sync::mpsc::Sender<Command>,
) {
    if let EventKind::ShellPrompt { id, .. } = &event.kind {
        if creating.is_none() {
            *creating = Some(id.op);
            front
                .try_send(Command::Submit(Submission {
                    text: "queued while approving".into(),
                    attachments: vec![],
                    images: vec![],
                    source: InputSource::Tui,
                }))
                .unwrap();
        } else if matches!(
            case,
            "protect-creating"
                | "buffered-back"
                | "buffered-no"
                | "buffered-close"
                | "buffered-close-no"
        ) && *creating != Some(id.op)
        {
            front
                .try_send(Command::AnswerShell {
                    id: *id,
                    answer: oclank_core::frontend::ShellAnswer::No,
                })
                .unwrap();
        }
    }
}

#[expect(
    clippy::exit,
    reason = "The isolated process exposes the actual interface exit status"
)]
#[test]
fn run() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    let (setup, redactor) = setup(&root, &case);
    let (sink, events_rx) = mpsc::channel();
    let (sender, commands) = tokio::sync::mpsc::channel(64);
    let session = Session::start(
        writer(&root, Arc::clone(&redactor)),
        setup,
        events(&root, &case, sender.clone(), sink),
    )
    .unwrap();
    sender
        .try_send(Command::Submit(Submission {
            text: "run native always fixture".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Tui,
        }))
        .unwrap();
    let runtime = crate::launch::runtime().unwrap();
    let engine = std::thread::spawn(move || {
        runtime.block_on(session.run(commands, Ending::Interactive, CancellationToken::new()))
    });
    let mut app = oclank_tui::App::new(Arc::clone(&redactor));
    if case.starts_with("buffered-close") || case == "buffered-source-close" {
        app.paste("must not submit");
    }
    buffered::observe(&root, &case, sender.clone());
    let shown = oclank_tui::run(&mut app, &events_rx, &mut |command| {
        let gate = buffered::command(&root, &case, &command);
        sender.blocking_send(command).ok();
        buffered::sent(&root, gate);
    });
    oclank_tui::test_support::clear();
    drop(sender);
    let ended = engine.join().unwrap();
    let code = crate::interactive::finish_native_fixture(ended, shown, &redactor);
    std::process::exit(i32::from(code));
}

fn wait_path(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "fixture gate: {path:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
