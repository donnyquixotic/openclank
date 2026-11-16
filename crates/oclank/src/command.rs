//! Linux command preparation captures a search path and resolves one executable without retaining native objects.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

mod backend;
pub(crate) mod client;
pub(crate) mod environment;
#[cfg(test)]
#[path = "../tests/command_supervisor/process.rs"]
pub(crate) mod fixture_process;
pub(crate) mod helper;
mod paths;
mod prepared;
pub(crate) mod supervisor;
pub(crate) mod transport;

pub(crate) use paths::DataRoots;
pub(crate) use prepared::PreparedCommand;

/// Failures before command policy evaluation; native details are screened at presentation.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PrepareError {
    #[error("invalid command arguments")]
    InvalidArguments,
    #[error("command not found")]
    NotFound,
    #[error("no usable command search directory outside the worktree")]
    NoUsableSearchPath,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("a command path is not UTF-8")]
    InvalidUtf8,
    #[error("the canonical executable name exceeds 4096 bytes")]
    CanonicalNameTooLong,
    #[error("a required command path is invalid")]
    InvalidPath,
    #[error("commands require a bound scope")]
    UnboundScope,
    #[error("the command scope differs from its search path")]
    ScopeMismatch,
}

/// The worktree and search directories fixed from one supplied session-start snapshot.
#[derive(Debug)]
pub(crate) struct SearchPath {
    worktree: PathBuf,
    directories: Vec<PathBuf>,
}

impl SearchPath {
    /// The canonical worktree excluded from this retained executable search path.
    pub(crate) fn worktree(&self) -> &Path {
        &self.worktree
    }

    /// Filters absolute resolvable directories outside W, retaining each first original spelling.
    ///
    /// Failed observations exclude that entry. Empty results filter the fixed fallback candidates;
    /// exhaustion refuses construction. Representation errors never trigger fallback.
    pub(crate) fn new(worktree: &Path, path: Option<&OsStr>) -> Result<Self, PrepareError> {
        Self::new_with_fallback(
            worktree,
            path,
            ["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from),
        )
    }

    fn new_with_fallback(
        worktree: &Path,
        path: Option<&OsStr>,
        fallback: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, PrepareError> {
        if !worktree.is_absolute() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
        let worktree = fs::canonicalize(worktree)?;
        if !fs::metadata(&worktree)?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        let mut directories =
            filter_directories(&worktree, path.into_iter().flat_map(env::split_paths))?;
        if directories.is_empty() {
            directories = filter_directories(&worktree, fallback)?;
        }
        if directories.is_empty() {
            return Err(PrepareError::NoUsableSearchPath);
        }
        Ok(Self {
            worktree,
            directories,
        })
    }

    /// Prepares one owned command from the current live binding, without granting permission.
    pub(crate) fn prepare_command(
        &self,
        argv: Vec<String>,
        binding: &crate::repository::Binding,
    ) -> Result<PreparedCommand, PrepareError> {
        PreparedCommand::prepare(self, argv, binding)
    }

    /// Resolves one validated argument vector without rereading ambient PATH or cwd.
    pub(crate) fn prepare(&self, argv: Vec<String>) -> Result<PreparedExecutable, PrepareError> {
        self.prepare_with(argv, |word| self.resolve(word))
    }

    fn prepare_with(
        &self,
        argv: Vec<String>,
        resolve: impl FnOnce(&str) -> Result<PathBuf, PrepareError>,
    ) -> Result<PreparedExecutable, PrepareError> {
        validate(&argv)?;
        let lookup = resolve(&argv[0])?;
        let canonical = fs::canonicalize(&lookup)?;
        let in_worktree = canonical.starts_with(&self.worktree);
        Ok(PreparedExecutable {
            argv,
            lookup: path_text(lookup)?,
            canonical: canonical_name(canonical)?,
            in_worktree,
        })
    }

    fn resolve(&self, word: &str) -> Result<PathBuf, PrepareError> {
        if word.contains('/') {
            let lookup = self.worktree.join(word);
            return match executable(&lookup) {
                Ok(true) => Ok(lookup),
                Ok(false) => Err(PrepareError::NotFound),
                Err(error) if absent(&error) => Err(PrepareError::NotFound),
                Err(error) => Err(error.into()),
            };
        }
        let mut denied = None;
        for directory in &self.directories {
            let lookup = directory.join(word);
            match executable(&lookup) {
                Ok(true) => return Ok(lookup),
                Ok(false) => {}
                Err(error) if absent(&error) => {}
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    denied = Some(error);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(denied.map_or(PrepareError::NotFound, PrepareError::Io))
    }
}

fn filter_directories(
    worktree: &Path,
    candidates: impl IntoIterator<Item = PathBuf>,
) -> Result<Vec<PathBuf>, PrepareError> {
    let mut seen = BTreeSet::new();
    let mut directories = Vec::new();
    for directory in candidates {
        if !directory.is_absolute() {
            continue;
        }
        let Ok(canonical) = fs::canonicalize(&directory) else {
            continue;
        };
        let Ok(metadata) = fs::metadata(&canonical) else {
            continue;
        };
        if metadata.is_dir() && !canonical.starts_with(worktree) && seen.insert(canonical) {
            directory.to_str().ok_or(PrepareError::InvalidUtf8)?;
            directories.push(directory);
        }
    }
    Ok(directories)
}

/// Executable facts only; argument spellings and data roots are still required before a decision.
#[derive(Debug)]
pub(crate) struct PreparedExecutable {
    argv: Vec<String>,
    lookup: String,
    canonical: String,
    in_worktree: bool,
}

impl PreparedExecutable {
    /// The model's original words, including unchanged `argv[0]`.
    pub(crate) fn argv(&self) -> &[String] {
        &self.argv
    }

    /// The absolute spelling selected by the lookup, later supplied to process creation.
    pub(crate) fn lookup(&self) -> &str {
        &self.lookup
    }

    /// The fully resolved executable name used for rule comparison.
    pub(crate) fn canonical(&self) -> &str {
        &self.canonical
    }

    /// Whether the canonical executable lies beneath canonical W by components.
    pub(crate) const fn in_worktree(&self) -> bool {
        self.in_worktree
    }

    /// Native final components of the original word, lookup and canonical executable.
    pub(crate) fn names(&self) -> [&str; 3] {
        [&self.argv[0], &self.lookup, &self.canonical].map(|path| {
            path.rsplit_once('/')
                .map_or(path.as_str(), |(_, name)| name)
        })
    }

    /// Original argument bytes and complete executable spellings, before presentation escaping.
    pub(crate) fn values(&self) -> impl Iterator<Item = &[u8]> {
        self.argv
            .iter()
            .map(String::as_bytes)
            .chain([self.lookup.as_bytes(), self.canonical.as_bytes()])
    }
}

fn validate(argv: &[String]) -> Result<(), PrepareError> {
    let bytes = argv
        .iter()
        .try_fold(0_usize, |count, word| count.checked_add(word.len()));
    if argv.is_empty()
        || argv.len() > 256
        || argv[0].is_empty()
        || argv.iter().any(|word| word.contains('\0'))
        || bytes.is_none_or(|count| count > 8192)
    {
        Err(PrepareError::InvalidArguments)
    } else {
        Ok(())
    }
}

fn executable(path: &Path) -> io::Result<bool> {
    if !fs::metadata(path)?.is_file() {
        return Ok(false);
    }
    rustix::fs::accessat(
        rustix::fs::CWD,
        path,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )?;
    Ok(true)
}

fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn path_text(path: PathBuf) -> Result<String, PrepareError> {
    path.into_os_string()
        .into_string()
        .map_err(|_| PrepareError::InvalidUtf8)
}

fn canonical_name(path: PathBuf) -> Result<String, PrepareError> {
    let name = path_text(path)?;
    if name.len() > 4096 {
        return Err(PrepareError::CanonicalNameTooLong);
    }
    Ok(name)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use backend::test_support;

pub(crate) use backend::open;

#[cfg(test)]
pub(crate) use client::tests::driver as native_client_fixture;

#[cfg(test)]
pub(crate) use client::test_support::synthetic as native_query_report_fixture;

#[cfg(test)]
pub(crate) use client::test_support::{
    FailureKind as NativeFailure, Point as NativePoint, run_collecting as native_release_fixture,
};
