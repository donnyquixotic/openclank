//! Complete unparsed source observations borrow the original binding and rules locks.

use std::ffi::OsStr;
use std::sync::Arc;

use super::{RulesLock, RulesLockError};
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::private::PrivateDirectory;
use crate::filesystem::identity::outside::source_snapshot::{SourceSnapshot, SourceSnapshotError};
use crate::filesystem::identity::project_source::{ProjectSource, ProjectSourceError};

pub(crate) use oclank_core::permissions::SourceKind;

/// Why the original locked source observations cannot be used together.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SourcesError {
    #[error(transparent)]
    Lock(#[from] RulesLockError),
    #[error("{kind:?} source: {source}")]
    Trusted {
        kind: SourceKind,
        source: SourceSnapshotError,
    },
    #[error(transparent)]
    Project(#[from] ProjectSourceError),
    #[cfg(target_os = "linux")]
    #[error("pending source: {0}")]
    Pending(#[source] SourceSnapshotError),
    #[error("source bodies require an established worktree association")]
    Unestablished,
    #[error("source transaction was invalidated; collect a fresh source set")]
    Invalidated,
}

struct Observations {
    global: SourceSnapshot,
    repository: SourceSnapshot,
    baseline: SourceSnapshot,
    project: ProjectSource,
}

/// Raw borrowed inputs; parsing, credentials, policy bounds, acknowledgements and durability remain required.
pub(crate) struct SourceBytes<'sources> {
    global: Option<&'sources [u8]>,
    repository: Option<&'sources [u8]>,
    baseline: Option<&'sources [u8]>,
    project: Option<&'sources [u8]>,
}

impl<'sources> SourceBytes<'sources> {
    /// Borrows one original raw source, preserving absence independently of an empty body.
    pub(crate) const fn get(&self, kind: SourceKind) -> Option<&'sources [u8]> {
        match kind {
            SourceKind::Global => self.global,
            SourceKind::Repository => self.repository,
            SourceKind::Baseline => self.baseline,
            SourceKind::Project => self.project,
        }
    }
}

/// Original four-source observations that expire with their retained locks or on any failed check.
pub(crate) struct SourceSet<'sources, 'scope, 'binding> {
    lock: &'sources mut RulesLock<'scope, 'binding>,
    observations: Option<Observations>,
}

impl<'scope, 'binding> RulesLock<'scope, 'binding> {
    /// Collects unparsed originals only after validating the established association.
    pub(crate) fn collect_sources(
        &mut self,
    ) -> Result<SourceSet<'_, 'scope, 'binding>, SourcesError> {
        self.collect_with(SourceSnapshot::open, ProjectSource::open)
    }

    fn collect_with(
        &mut self,
        mut trusted: impl FnMut(
            &Arc<PrivateDirectory>,
            &OsStr,
        ) -> Result<SourceSnapshot, SourceSnapshotError>,
        project: impl FnOnce(&Arc<DirectoryIdentity>) -> Result<ProjectSource, ProjectSourceError>,
    ) -> Result<SourceSet<'_, 'scope, 'binding>, SourcesError> {
        self.recheck()?;
        if !self.scope.is_established().map_err(RulesLockError::from)? {
            return Err(SourcesError::Unestablished);
        }
        let key = self.scope.binding.repository_key();
        let repository = format!("{}.toml", key.as_str());
        let baseline = format!("{}.project.toml", key.as_str());
        let mut global =
            trusted(self.namespace()?, OsStr::new("global.toml")).map_err(|source| {
                SourcesError::Trusted {
                    kind: SourceKind::Global,
                    source,
                }
            })?;
        check_collected(self, &mut [(SourceKind::Global, &mut global)])?;
        let mut repository =
            trusted(self.namespace()?, OsStr::new(&repository)).map_err(|source| {
                SourcesError::Trusted {
                    kind: SourceKind::Repository,
                    source,
                }
            })?;
        check_collected(
            self,
            &mut [
                (SourceKind::Global, &mut global),
                (SourceKind::Repository, &mut repository),
            ],
        )?;
        let mut baseline = trusted(self.namespace()?, OsStr::new(&baseline)).map_err(|source| {
            SourcesError::Trusted {
                kind: SourceKind::Baseline,
                source,
            }
        })?;
        check_collected(
            self,
            &mut [
                (SourceKind::Global, &mut global),
                (SourceKind::Repository, &mut repository),
                (SourceKind::Baseline, &mut baseline),
            ],
        )?;
        let project = project(self.scope.discovery.worktree())?;
        let mut selected = SourceSet {
            lock: self,
            observations: Some(Observations {
                global,
                repository,
                baseline,
                project,
            }),
        };
        selected.recheck()?;
        Ok(selected)
    }
}

impl SourceSet<'_, '_, '_> {
    /// Rechecks all original inputs before lending bytes while retaining both locks.
    pub(crate) fn contents(&mut self) -> Result<SourceBytes<'_>, SourcesError> {
        self.recheck()?;
        let observations = self
            .observations
            .as_ref()
            .ok_or(SourcesError::Invalidated)?;
        Ok(SourceBytes {
            global: observations.global.bytes(),
            repository: observations.repository.bytes(),
            baseline: observations.baseline.bytes(),
            project: observations.project.bytes(),
        })
    }

    /// Invalidates this transaction permanently if any original source or scope check fails.
    pub(crate) fn recheck(&mut self) -> Result<(), SourcesError> {
        let mut observations = self.observations.take().ok_or(SourcesError::Invalidated)?;
        observations.recheck(self.lock)?;
        self.observations = Some(observations);
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    fn recheck_with(
        &mut self,
        trusted: impl FnOnce(
            &mut RulesLock<'_, '_>,
            &mut [(SourceKind, &mut SourceSnapshot)],
        ) -> Result<(), SourcesError>,
        project: impl FnOnce(&mut ProjectSource) -> Result<(), ProjectSourceError>,
    ) -> Result<(), SourcesError> {
        let mut observations = self.observations.take().ok_or(SourcesError::Invalidated)?;
        observations.recheck_with(self.lock, trusted, project)?;
        self.observations = Some(observations);
        Ok(())
    }
}

impl Observations {
    fn recheck(&mut self, lock: &mut RulesLock<'_, '_>) -> Result<(), SourcesError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                lock,
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_with(lock, check_collected, ProjectSource::recheck)
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn recheck_with(
        &mut self,
        lock: &mut RulesLock<'_, '_>,
        trusted: impl FnOnce(
            &mut RulesLock<'_, '_>,
            &mut [(SourceKind, &mut SourceSnapshot)],
        ) -> Result<(), SourcesError>,
        project: impl FnOnce(&mut ProjectSource) -> Result<(), ProjectSourceError>,
    ) -> Result<(), SourcesError> {
        trusted(
            lock,
            &mut [
                (SourceKind::Global, &mut self.global),
                (SourceKind::Repository, &mut self.repository),
                (SourceKind::Baseline, &mut self.baseline),
            ],
        )?;
        project(&mut self.project)?;
        lock.recheck()?;
        Ok(())
    }
}

fn check_collected(
    lock: &mut RulesLock<'_, '_>,
    sources: &mut [(SourceKind, &mut SourceSnapshot)],
) -> Result<(), SourcesError> {
    check_collected_with(lock, sources, SourceSnapshot::recheck)
}

fn check_collected_with(
    lock: &mut RulesLock<'_, '_>,
    sources: &mut [(SourceKind, &mut SourceSnapshot)],
    mut read: impl FnMut(&mut SourceSnapshot) -> Result<(), SourceSnapshotError>,
) -> Result<(), SourcesError> {
    lock.recheck()?;
    for (kind, snapshot) in sources {
        read(snapshot).map_err(|source| SourcesError::Trusted {
            kind: *kind,
            source,
        })?;
        lock.recheck()?;
    }
    Ok(())
}

pub(in crate::filesystem::identity::outside) mod durability;
pub(crate) mod replacement;

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod frame;
