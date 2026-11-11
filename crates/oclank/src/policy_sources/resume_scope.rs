//! Resume source selection requires the recorded roots and every declared binding to match discovery.

use std::path::Path;

use oclank_core::record::{GitDirectories, Header, Record, RecordBody};
use oclank_core::redact::Redactor;

use crate::repository::{Binding, ScopeError, Selection};

/// A failed current binding leaves recovery records usable without selecting fresh sources.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ScopeFailure {
    #[error("the recorded scope no longer matches; start a new session in the project")]
    Mismatch,
    #[error("a scope identity contains a credential")]
    Credential,
    #[error(transparent)]
    Discovery(#[from] ScopeError),
}

/// Represented current roots plus the legacy rotation needed before fresh policy publication.
pub(crate) struct ResumedScope {
    pub(crate) binding: Binding,
    pub(crate) git_upgrade: Option<GitDirectories>,
}

impl ResumedScope {
    /// Discovers from the first recorded worktree, independently of the invocation directory.
    pub(crate) fn discover(
        records: &[Record],
        data: &Path,
        redactor: &Redactor,
    ) -> Result<Self, ScopeFailure> {
        let first = first(records)?;
        screen_header(first, redactor)?;
        let selected = Selection::discover(Path::new(&first.worktree), data)?;
        if selected.credential_in_locators(redactor)? {
            return Err(ScopeFailure::Credential);
        }
        Self::validate(
            records,
            selected.binding().map_err(ScopeError::from)?,
            redactor,
        )
    }

    fn validate(
        records: &[Record],
        binding: Binding,
        redactor: &Redactor,
    ) -> Result<Self, ScopeFailure> {
        let recorded = first(records)?;
        let Some(scope) = binding.sources() else {
            return Err(ScopeFailure::Mismatch);
        };
        if binding
            .identities()
            .into_iter()
            .any(|path| redactor.finds_credential(path))
        {
            return Err(ScopeFailure::Credential);
        }
        if scope.repository != recorded.repository || scope.worktree != recorded.worktree {
            return Err(ScopeFailure::Mismatch);
        }
        let git = match &binding {
            Binding::Repository { git, .. } => Some(git),
            Binding::Plain(_) => None,
            Binding::Unbound(_) => return Err(ScopeFailure::Mismatch),
        };
        let mut legacy = true;
        for record in records {
            let header = match &record.body {
                RecordBody::Header(header) => header,
                RecordBody::SegmentClosed(closed) => {
                    let RecordBody::Header(header) = &closed.next_header.body else {
                        return Err(ScopeFailure::Mismatch);
                    };
                    header
                }
                _ => continue,
            };
            screen_header(header, redactor)?;
            if header.repository != recorded.repository
                || header.worktree != recorded.worktree
                || header.git.as_ref().is_some_and(|known| Some(known) != git)
            {
                return Err(ScopeFailure::Mismatch);
            }
            legacy &= header.git.is_none();
        }
        let git_upgrade = git.filter(|_| legacy).cloned();
        Ok(Self {
            binding,
            git_upgrade,
        })
    }

    /// Child sources use their own worktree, but must share the root's repository and common Git directory.
    pub(crate) fn shares_repository(&self, root: &Self) -> bool {
        match (&self.binding, &root.binding) {
            (
                Binding::Repository {
                    repository, git, ..
                },
                Binding::Repository {
                    repository: root,
                    git: root_git,
                    ..
                },
            ) => repository == root && git.common_dir() == root_git.common_dir(),
            (Binding::Plain(work), Binding::Plain(root)) => work == root,
            _ => false,
        }
    }
}

fn first(records: &[Record]) -> Result<&Header, ScopeFailure> {
    match records.first().map(|record| &record.body) {
        Some(RecordBody::Header(header)) => Ok(header),
        _ => Err(ScopeFailure::Mismatch),
    }
}

fn screen_header(header: &Header, redactor: &Redactor) -> Result<(), ScopeFailure> {
    let git = header.git.as_ref();
    if [
        Some(header.repository.as_str()),
        Some(header.worktree.as_str()),
        git.map(GitDirectories::git_dir),
        git.map(GitDirectories::common_dir),
    ]
    .into_iter()
    .flatten()
    .any(|path| redactor.finds_credential(path))
    {
        return Err(ScopeFailure::Credential);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
