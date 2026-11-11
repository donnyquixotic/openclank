//! Policy inputs are collected once without locks, writes or retained filesystem proofs.

use std::io;
use std::path::Path;

use oclank_core::permissions::SourceKind;
use oclank_core::record::ContentHash;

pub(crate) mod grants;
mod literal;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Current-policy reload state awaits its session coordinator"
    )
)]
pub(crate) mod load;
mod native;
mod read;
pub(crate) mod resume_scope;
pub(crate) mod start;
pub(crate) mod transaction;
mod validate;
pub(crate) use validate::{LoadError, Validated};

/// Canonical, representable roots already selected by repository discovery.
pub(crate) struct Scope<'a> {
    pub(crate) repository: &'a str,
    pub(crate) worktree: &'a str,
}

/// Complete source bytes; absence stays distinct from a present empty document.
pub(crate) struct Collected {
    sources: [Option<Vec<u8>>; 4],
}

impl Collected {
    /// Collects the other inputs while a grant transaction owns the Repository read.
    fn for_grant(data: &Path, scope: &Scope<'_>) -> Result<Self, ReadError> {
        Self::selected(
            &native::Native,
            data,
            Some(scope),
            Selection::WithoutRepository,
        )
    }

    /// Validates every source whole and projects literals once, without activating policy.
    pub(crate) fn validate(
        self,
        scope: Option<&Scope<'_>>,
        redactor: &oclank_core::redact::Redactor,
    ) -> Result<Validated, LoadError> {
        Validated::collect(self, redactor, |selector, field| {
            literal::classify(
                selector,
                field,
                scope.map(|scope| Path::new(scope.worktree)),
            )
        })
    }

    /// Reads the selected sources once, refusing the complete collection on any failure.
    /// The data directory must exist; an unbound scope selects only Global.
    pub(crate) fn read(data: &Path, scope: Option<&Scope<'_>>) -> Result<Self, ReadError> {
        Self::with(&native::Native, data, scope)
    }

    fn with(
        fs: &impl Filesystem,
        data: &Path,
        scope: Option<&Scope<'_>>,
    ) -> Result<Self, ReadError> {
        Self::selected(fs, data, scope, Selection::All)
    }

    fn selected(
        fs: &impl Filesystem,
        data: &Path,
        scope: Option<&Scope<'_>>,
        selection: Selection,
    ) -> Result<Self, ReadError> {
        let mut sources = [const { None }; 4];
        let data = fs
            .canonicalize(data)
            .map_err(|error| failure(SourceKind::Global, &error))?;
        let rules = data.join("rules");
        if read::directory(fs, &rules, true, SourceKind::Global)? {
            let resolved = fs
                .canonicalize(&rules)
                .map_err(|error| failure(SourceKind::Global, &error))?;
            read::outside(&resolved, &data, scope, SourceKind::Global)?;
            let global = rules.join("global.toml");
            if read::file(fs, &global, true, SourceKind::Global)? {
                let resolved = fs
                    .canonicalize(&global)
                    .map_err(|error| failure(SourceKind::Global, &error))?;
                read::outside(&resolved, &data, scope, SourceKind::Global)?;
                sources[0] = Some(read::bytes(fs, &global, true, SourceKind::Global)?);
            }
            if let Some(scope) = scope {
                let key = ContentHash::of(scope.repository.as_bytes());
                if selection == Selection::All {
                    sources[1] = read::source(
                        fs,
                        &rules.join(format!("{}.toml", key.as_str())),
                        false,
                        SourceKind::Repository,
                    )?;
                }
                sources[2] = read::source(
                    fs,
                    &rules.join(format!("{}.project.toml", key.as_str())),
                    false,
                    SourceKind::Baseline,
                )?;
            }
        }
        if let Some(scope) = scope {
            let project = Path::new(scope.worktree).join(".oclank");
            if read::directory(fs, &project, false, SourceKind::Project)? {
                sources[3] =
                    read::source(fs, &project.join("config.toml"), false, SourceKind::Project)?;
            }
        }
        Ok(Self { sources })
    }

    /// Borrows exactly the bytes collected for this source family.
    pub(crate) fn get(&self, kind: SourceKind) -> Option<&[u8]> {
        let index = match kind {
            SourceKind::Global => 0,
            SourceKind::Repository => 1,
            SourceKind::Baseline => 2,
            SourceKind::Project => 3,
        };
        self.sources[index].as_deref()
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Selection {
    All,
    WithoutRepository,
}

/// Fixed causes never retain source text, filesystem paths or native error messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum ReadProblem {
    #[error("filesystem operation failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("source namespace or file has the wrong kind")]
    WrongKind,
    #[error("user source resolves into the repository or worktree")]
    InsideWorktree,
    #[error("source exceeds 1 MiB")]
    TooLarge,
}

/// A collection failure identifies only a source family and a safe typed cause.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{kind:?} source: {problem}")]
pub(crate) struct ReadError {
    pub(crate) kind: SourceKind,
    pub(crate) problem: ReadProblem,
}

fn failure(kind: SourceKind, error: &io::Error) -> ReadError {
    ReadError {
        kind,
        problem: ReadProblem::Io(error.kind()),
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Directory,
    File,
    Link,
    Other,
}

/// Native operations and fault/counting fixtures share the same collection algorithm.
trait Filesystem {
    fn kind(&self, path: &Path, follow: bool) -> io::Result<Kind>;
    fn canonicalize(&self, path: &Path) -> io::Result<std::path::PathBuf>;
    fn read(&self, path: &Path, follow: bool) -> io::Result<Vec<u8>>;
}

#[cfg(test)]
mod tests;
