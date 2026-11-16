//! The real native adapter is wrapped only to arrange an independently lost exit or release expiry.

use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) use crate::command::client::test_support::{FailureKind, Point};

/// Native preparation and dispatch tripwires retain one invocation through a forced release failure.
pub(crate) struct Native {
    backend: Backend,
    point: Point,
    kind: FailureKind,
    prepared: AtomicUsize,
    dispatched: Arc<AtomicUsize>,
    gate: Option<PathBuf>,
}

impl Native {
    /// Builds the adapter for commands in `worktree`.
    pub(crate) fn new(
        worktree: &Path,
        executable: PathBuf,
        point: Point,
        kind: FailureKind,
    ) -> Self {
        let shell = if matches!(point, Point::LaunchError) {
            use std::os::unix::fs::PermissionsExt as _;
            let vanishing = worktree.join("vanishing");
            std::fs::write(&vanishing, b"#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&vanishing, std::fs::Permissions::from_mode(0o700)).unwrap();
            vanishing.to_str().unwrap().to_owned()
        } else {
            "/bin/sh".to_owned()
        };
        Self {
            backend: Backend {
                shell,
                workspace: worktree.to_str().unwrap().to_owned(),
                environment: Arc::new(Environment::new([], &[])),
                self_exe: executable,
            },
            point,
            kind,
            prepared: AtomicUsize::new(0),
            dispatched: Arc::new(AtomicUsize::new(0)),
            gate: None,
        }
    }
    /// Holds launch until the parent has observed the real interface in raw mode.
    pub(crate) fn with_gate(mut self, path: PathBuf) -> Self {
        self.gate = Some(path);
        self
    }
}

impl CommandBackend for Native {
    fn prepare(&self, call: &ShellCall, stop: &Stop) -> Result<Box<dyn Prepared>, CommandFailure> {
        assert_eq!(
            self.prepared.fetch_add(1, Ordering::SeqCst),
            0,
            "later call reached native preparation"
        );
        stop.check()?;
        let invocation = self.backend.invocation(call);
        Ok(Box::new(Fault {
            invocation,
            point: self.point,
            kind: self.kind,
            dispatched: Arc::clone(&self.dispatched),
            gate: self.gate.clone(),
        }))
    }
}

/// One real invocation with its selected terminal and release observation.
struct Fault {
    gate: Option<PathBuf>,
    invocation: Invocation,
    point: Point,
    kind: FailureKind,
    dispatched: Arc<AtomicUsize>,
}
impl Prepared for Fault {
    fn timeout(&self) -> std::time::Duration {
        self.invocation.timeout()
    }
    fn env_policy(&self) -> &ContentHash {
        self.invocation.env_policy()
    }
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        assert_eq!(
            self.dispatched.fetch_add(1, Ordering::SeqCst),
            0,
            "later call reached native dispatch"
        );
        if let Some(gate) = &self.gate {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !gate.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "native fixture release gate"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        if matches!(self.point, Point::LaunchError) {
            std::fs::remove_file(&self.invocation.shell).unwrap();
        }
        let spec = SandboxSpec {
            lookup: Cow::Borrowed(&self.invocation.shell),
            argv: Cow::Borrowed(&self.invocation.argv),
            cwd: Cow::Borrowed(&self.invocation.workspace),
            environment: Cow::Borrowed(self.invocation.environment.variables()),
            timeout_ms: self.invocation.timeout_ms,
            engine_pid: if matches!(self.point, Point::Lost) {
                0
            } else {
                std::process::id()
            },
        };
        let result = client::test_support::run(
            &self.invocation.self_exe,
            &spec,
            context,
            stop,
            (self.point, self.kind),
            &mut || {},
            &mut |identity, command| started(identity, command.pgid),
        );
        assert!(
            matches!(
                (&self.kind, &result),
                (FailureKind::Wait, Err(Failure::Wait(_)))
                    | (FailureKind::BoundedNoExit, Err(Failure::NoExitAfterKill))
            ),
            "wrong producer failure"
        );
        result
            .map_err(|error| failure(&error))
            .map(|_| panic!("unreaped supervisor released an account"))
    }
}
