//! Source writers hold one repository lock from the target read through durable publication.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oclank_core::permissions::SourceKind;
use oclank_core::record::{
    ContentHash, DirectoryEffects, LockGuard, SessionId, create_dir_durably,
};

use super::{Filesystem, ReadError, Scope, failure, read};

pub(crate) mod document;
mod native;
pub(crate) mod update;

/// Only the two engine-owned policy documents can be publication targets.
#[derive(Clone, Copy)]
pub(super) enum Target {
    Repository,
    Baseline,
}

impl Target {
    const fn kind(self) -> SourceKind {
        match self {
            Self::Repository => SourceKind::Repository,
            Self::Baseline => SourceKind::Baseline,
        }
    }
    const fn suffix(self) -> &'static str {
        match self {
            Self::Repository => ".toml",
            Self::Baseline => ".project.toml",
        }
    }
}

/// Write failures retain only source identity, fixed stages and operating-system error kinds.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TransactionError {
    #[error(transparent)]
    Read(#[from] ReadError),
    #[error("policy source lock is busy")]
    LockBusy,
    #[error("{stage} failed: {kind:?}")]
    Io {
        stage: &'static str,
        kind: io::ErrorKind,
    },
}

fn io_failure(stage: &'static str, error: &io::Error) -> TransactionError {
    TransactionError::Io {
        stage,
        kind: error.kind(),
    }
}

/// A real file system and the fault/power-loss fixture execute the same write protocol.
pub(super) trait WriteEffects: Filesystem + DirectoryEffects {
    type File: Write;
    fn try_lock(&self, path: &Path) -> io::Result<Option<LockGuard>>;
    fn now(&self) -> Instant;
    fn wait(&self, duration: Duration);
    fn create_new(&self, path: &Path) -> io::Result<Self::File>;
    fn sync_file(&self, file: &Self::File) -> io::Result<()>;
    fn sync_existing(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
}

/// A locked target and its single original read; publication consumes the transaction.
pub(super) struct Transaction<'a, F: WriteEffects> {
    effects: &'a F,
    rules: PathBuf,
    path: PathBuf,
    original: Option<Vec<u8>>,
    _guard: LockGuard,
}

impl<'a, F: WriteEffects> Transaction<'a, F> {
    /// Establishes directory durability and containment before taking the lock and reading once.
    fn open(
        effects: &'a F,
        data: &Path,
        scope: &Scope<'_>,
        target: Target,
    ) -> Result<Self, TransactionError> {
        let rules = data.join("rules");
        create_dir_durably(effects, &rules)
            .map_err(|error| io_failure("rules directory durability", &error))?;
        let data = effects
            .canonicalize(data)
            .map_err(|error| failure(target.kind(), &error))?;
        if !read::directory(effects, &rules, true, target.kind())? {
            return Err(io_failure(
                "rules directory",
                &io::ErrorKind::NotFound.into(),
            ));
        }
        let rules = effects
            .canonicalize(&rules)
            .map_err(|error| failure(target.kind(), &error))?;
        read::outside(&rules, &data, Some(scope), target.kind())?;
        let key = ContentHash::of(scope.repository.as_bytes());
        let guard = take_lock(effects, &rules.join(format!("{}.lock", key.as_str())))?;
        let path = rules.join(format!("{}{}", key.as_str(), target.suffix()));
        let original = read::source(effects, &path, false, target.kind())?;
        Ok(Self {
            effects,
            rules,
            path,
            original,
            _guard: guard,
        })
    }

    /// Borrows the target bytes read under the lock; complete semantic validation remains required.
    fn original(&self) -> Option<&[u8]> {
        self.original.as_deref()
    }

    /// Syncs an equal, already visible document before reporting it durable.
    fn reuse(self) -> Result<(), TransactionError> {
        self.effects
            .sync_existing(&self.path)
            .map_err(|error| io_failure("existing source sync", &error))?;
        self.effects
            .sync_directory(&self.rules)
            .map_err(|error| io_failure("rules directory sync", &error))
    }

    /// Publishes already validated complete bytes without readback or rollback.
    fn replace(self, bytes: &[u8]) -> Result<(), TransactionError> {
        let temporary = self.rules.join(format!("{}.new", SessionId::generate()));
        let mut file = self
            .effects
            .create_new(&temporary)
            .map_err(|error| io_failure("temporary creation", &error))?;
        let installed = file
            .write_all(bytes)
            .and_then(|()| self.effects.sync_file(&file))
            .and_then(|()| {
                drop(file);
                self.effects.rename(&temporary, &self.path)
            });
        if let Err(error) = installed {
            // A leftover temporary is inert; the publication failure remains the useful error.
            let _ = self.effects.remove(&temporary);
            return Err(io_failure("source publication", &error));
        }
        self.effects
            .sync_directory(&self.rules)
            .map_err(|error| io_failure("rules directory sync", &error))
    }
}

fn take_lock(effects: &impl WriteEffects, path: &Path) -> Result<LockGuard, TransactionError> {
    let deadline = effects.now() + Duration::from_secs(5);
    loop {
        if effects.now() >= deadline {
            return Err(TransactionError::LockBusy);
        }
        if let Some(guard) = effects
            .try_lock(path)
            .map_err(|error| io_failure("rules lock", &error))?
        {
            return Ok(guard);
        }
        let remaining = deadline.saturating_duration_since(effects.now());
        effects.wait(remaining.min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests;
