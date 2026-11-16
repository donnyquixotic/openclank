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
    /// Builds the adapter from the real fixture scope and data roots.
    pub(crate) fn new(
        worktree: &Path,
        data: &Path,
        executable: PathBuf,
        point: Point,
        kind: FailureKind,
    ) -> Self {
        Self {
            backend: Backend {
                search: SearchPath::new(worktree, Some(std::ffi::OsStr::new("/usr/bin:/bin")))
                    .unwrap(),
                binding: crate::repository::Selection::discover(worktree, data)
                    .unwrap()
                    .binding()
                    .unwrap(),
                data: Arc::new(DataRoots::new(data, data).unwrap()),
                environment: vec![].into(),
                home: Some(data.to_owned()),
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
        let invocation = self.backend.prepare_invocation(call, stop)?;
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
    fn facts(&self) -> CommandFacts<'_> {
        self.invocation.facts()
    }
    fn lookup(&self) -> &str {
        self.invocation.lookup()
    }

    fn argv(&self) -> &[String] {
        self.invocation.argv()
    }
    fn timeout(&self) -> std::time::Duration {
        self.invocation.timeout()
    }
    fn env_policy(&self) -> &ContentHash {
        self.invocation.env_policy()
    }
    fn configure_rule(
        &mut self,
        pass: &[String],
        timeout: std::time::Duration,
    ) -> Result<(), CommandFailure> {
        self.invocation.configure_rule(pass, timeout)
    }

    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        spawned: &mut dyn FnMut(),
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
        let executable = self.invocation.command.executable();
        if matches!(self.point, Point::LaunchError) {
            std::fs::remove_file(executable.lookup()).unwrap();
        }
        let spec = SandboxSpec {
            terminal: super::super::transport::Terminal::Inherited,
            lookup: executable.lookup().into(),
            argv: executable.argv().into(),
            cwd: self.invocation.command.worktree().to_str().unwrap().into(),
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
            spawned,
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
