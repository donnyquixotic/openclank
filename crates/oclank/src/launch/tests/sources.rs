use std::sync::Mutex;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::super::*;
use crate::policy_sources::asynchronous::Sources;
use crate::policy_sources::start::tests::Fixture;
use oclank_core::frontend::{Command, EventKind, PermissionEvent};
use oclank_core::permissions::builtin_policy;
use oclank_core::permissions::source_load::{PolicySource, Request, SourceFuture};
use oclank_core::record::{RecordBody, open};
use oclank_core::session::Ending;

struct CancelAfterLoad {
    source: Sources,
    sender: Mutex<Option<mpsc::Sender<Command>>>,
    baseline: PathBuf,
}
impl PolicySource for CancelAfterLoad {
    fn attempt(&self, request: Request) -> SourceFuture {
        let future = self.source.attempt(request);
        let sender = self.sender.lock().unwrap().take().unwrap();
        let baseline = self.baseline.clone();
        Box::pin(async move {
            let result = future.await;
            assert!(baseline.exists(), "native baseline transaction finished");
            sender.send(Command::Cancel).await.unwrap();
            tokio::task::yield_now().await;
            result
        })
    }
}

#[test]
fn cancellation_after_a_native_baseline_write_preserves_it_and_the_old_session_policy() {
    let f = Fixture::new();
    std::fs::write(
        std::path::Path::new(f.scope().worktree).join(".oclank/config.toml"),
        "version=1\nprotected_paths=['new-protection']",
    )
    .unwrap();
    let binding = repository::Binding::Plain(f.scope().worktree.into());
    let connection = connect::echo(&"echo/echo".parse().unwrap()).unwrap();
    let current = builtin_policy(PermissionMode::Ask, f.sandbox.clone());
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::ReloadPermissions).unwrap();
    let source = CancelAfterLoad {
        source: Sources::new(
            f.data.clone(),
            binding.clone(),
            Arc::clone(&connection.redactor),
        ),
        sender: Mutex::new(Some(sender)),
        baseline: f.baseline(),
    };
    let id = SessionId::generate();
    let layout = Layout::new(f.data.join("sessions").join(id.to_string()));
    let writer = Writer::create(
        Arc::new(FileSystem),
        Arc::clone(&connection.redactor),
        layout.clone(),
        binding.session(id),
    )
    .unwrap();
    let mut config = setup(connection, current.clone(), PermissionMode::FullAuto);
    config.sources = Some(Arc::new(source));
    let events: Arc<Mutex<Vec<PermissionEvent>>> = Arc::default();
    let seen = Arc::clone(&events);
    let session = Session::start(
        writer,
        config,
        Box::new(move |event| {
            if let EventKind::Permissions(progress) = event.kind {
                seen.lock().unwrap().push(progress);
            }
        }),
    )
    .unwrap();
    assert_eq!(
        runtime()
            .unwrap()
            .block_on(session.run(commands, Ending::Exec, CancellationToken::new()))
            .unwrap(),
        oclank_core::session::RunCompletion::Completed(None)
    );
    let baseline = std::fs::read_to_string(f.baseline()).unwrap();
    assert!(baseline.contains("new-protection"));
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PermissionEvent::Stopped { .. }))
    );
    assert!(
        !events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PermissionEvent::Applied { .. }))
    );
    let reopened = open(Arc::new(FileSystem), Arc::new(Redactor::new()), layout).unwrap();
    let policies: Vec<_> = reopened
        .records
        .iter()
        .filter_map(|r| match &r.body {
            RecordBody::Policy(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(policies, [&current]);
    f.assert_unlocked();
}
