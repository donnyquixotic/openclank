//! Metadata doubles count observations and make any accidental process dispatch fail.

use super::*;
use crate::permissions::{
    FloorPathFacts, LiteralProjection, RootTargets, SourceEnvelope, SourceKind, builtin_policy,
};
use crate::record::{ContentHash, PermissionMode, SandboxKind, SandboxState};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub(super) fn policy() -> Policy {
    builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

pub(super) fn spelling(value: &str) -> Spelling {
    Spelling::new(
        value
            .split('/')
            .filter(|part| !part.is_empty())
            .map(|part| part.as_bytes().to_vec())
            .collect(),
        SpellingRole::Traversed,
    )
    .unwrap()
}

pub(super) fn rules(source: &str) -> CommandRules {
    let redactor = Redactor::new();
    let source = SourceEnvelope::parse(SourceKind::Global, Some(source.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(if literal.as_str() == "/inactive" {
                LiteralProjection::Absent
            } else {
                LiteralProjection::Present(literal.as_str().to_owned())
            })
        })
        .unwrap();
    CommandRules::from_sources(Some(&source), None, None).unwrap()
}

pub(super) fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
}

#[derive(Default)]
pub(super) struct Backend {
    pub observations: AtomicUsize,
    pub canonical: Option<String>,
}

impl CommandBackend for Backend {
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure> {
        stop.check()?;
        self.observations.fetch_add(1, Ordering::SeqCst);
        if call.argv()[0] == "missing" {
            return Err(CommandFailure::Preparation("lookup unavailable".into()));
        }
        Ok(Box::new(Prepared {
            argv: call.argv().to_vec(),
            canonical: self
                .canonical
                .clone()
                .unwrap_or_else(|| call.argv()[0].clone()),
            roots: [spelling("data"), spelling("data")],
        }))
    }

    fn script_path(&self, value: &str, stop: &Stop) -> Result<ScriptPathFacts, CommandFailure> {
        stop.check()?;
        self.observations.fetch_add(1, Ordering::SeqCst);
        let value = if value.starts_with('/') {
            value.to_owned()
        } else {
            format!("/work/{value}")
        };
        let lexical = spelling(&value);
        let resolved = if value.ends_with("unresolved") {
            Err(std::io::ErrorKind::PermissionDenied)
        } else {
            Ok(lexical.clone())
        };
        Ok(ScriptPathFacts {
            lexical,
            resolved,
            worktree: spelling("work"),
            data_roots: [spelling("data"), spelling("data")],
            values: vec![value.into_bytes()],
        })
    }
}

struct Prepared {
    argv: Vec<String>,
    canonical: String,
    roots: [Spelling; 2],
}

impl PreparedCommand for Prepared {
    fn facts(&self) -> crate::tools::command::CommandFacts<'_> {
        let name = self.canonical.rsplit('/').next().unwrap();
        crate::tools::command::CommandFacts {
            values: self
                .argv
                .iter()
                .map(String::as_bytes)
                .chain([self.canonical.as_bytes()])
                .collect(),
            spellings: vec![],
            data_roots: [&self.roots[0], &self.roots[1]],
            names: [name; 3],
            canonical: &self.canonical,
            worktree_components: None,
            words: &self.argv[1..],
            arguments: vec![],
            floor_paths: FloorPathFacts {
                root_targets: RootTargets::NoRoot,
                output_outside_git: None,
            },
        }
    }
    fn lookup(&self) -> &str {
        &self.argv[0]
    }
    fn argv(&self) -> &[String] {
        &self.argv
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(5)
    }
    fn env_policy(&self) -> &ContentHash {
        panic!("metadata observation has no environment authority")
    }
    fn run(
        self: Box<Self>,
        _: &crate::capture::CaptureContext,
        _: &Stop,
        _: &mut dyn FnMut(),
        _: &mut dyn FnMut(crate::record::ProcessIdentity, u32) -> bool,
    ) -> Result<crate::tools::command::ReleasedCommand, CommandFailure> {
        panic!("script screening must never run a metadata-only invocation")
    }
}

pub(super) fn prepare(source: &str, policy: Policy, backend: &Backend) -> PreparedScript {
    PreparedScript::prepare(
        ScriptInput::parse(source, 5, &Redactor::new()).unwrap(),
        Arc::new(policy),
        backend,
        &stop(),
    )
    .unwrap()
}
