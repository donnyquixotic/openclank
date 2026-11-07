//! Every fixed installation slot retains original native metadata without constructing built-in authority.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use oclank_core::permissions::CommandSelectorError;
use tokio_util::sync::CancellationToken;

use super::{OriginalPath, SystemPathError, SystemPathMetadata};
use crate::filesystem::identity::installation_plan::{
    self, InstallationSlot, MetadataClass, Program,
};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::procfs::Procfs;
use crate::filesystem::identity::{IdentityError, VerificationError, entry::EntryError};

mod frame;
pub(in crate::filesystem::identity) mod slot;
use slot::SlotMetadata;

/// Fixed catalog failures retain no supplied paths or arbitrary library payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum CatalogError {
    #[error("additional built-in toolchain roots are unsupported")]
    UnsupportedBuiltinRoots,
    #[error("native built-in installation is unsupported")]
    UnsupportedBuiltinInstallation,
    #[error("original installation slot metadata changed")]
    Changed,
    #[error("binary installation plan did not produce every required slot")]
    IncompletePlan,
    #[error("binary installation selector failed: {0}")]
    Selector(#[from] CommandSelectorError),
    #[error("native installation metadata failed: {0}")]
    Native(#[from] SystemPathError),
    #[error("installation identity query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("installation catalog storage is unavailable")]
    Storage,
    #[error("installation catalog collection was cancelled")]
    Cancelled,
    #[error("installation catalog collection exceeded its deadline")]
    TimedOut,
    #[error("installation catalog directory verification failed: {0}")]
    Identity(EntryError),
}

impl From<IdentityError> for CatalogError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            other => Self::Identity(other.into()),
        }
    }
}

impl From<io::Error> for CatalogError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<std::collections::TryReserveError> for CatalogError {
    fn from(_: std::collections::TryReserveError) -> Self {
        Self::Storage
    }
}

/// A physical device/inode projection without program-binding or source authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::filesystem::identity) struct ObjectId {
    device: u64,
    inode: u64,
}

/// One binary slot's original observation, without program-binding or projection authority.
pub(crate) struct ObservedSlot<'kernel> {
    slot: InstallationSlot,
    observation: SystemPathMetadata<'static, 'kernel>,
    object: Option<ObjectId>,
}

impl<'kernel> ObservedSlot<'kernel> {
    /// Returns the code-owned lookup and program recipe.
    pub(crate) const fn slot(&self) -> InstallationSlot {
        self.slot
    }

    /// Borrows retained native facts before credential, origin or source projection checks.
    pub(crate) const fn observation(&self) -> &SystemPathMetadata<'static, 'kernel> {
        &self.observation
    }
}

/// All fixed-slot metadata, before original origin/exclusion checks or built-in factory assembly.
///
/// No grouping or projection occurs here. Namespace/root enforcement, original R/W exclusions,
/// credential screening and complete immutable factories remain prerequisites of source authority.
pub(crate) struct InstallationCatalog<'kernel> {
    slots: [ObservedSlot<'kernel>; 69],
}

impl<'kernel> InstallationCatalog<'kernel> {
    /// Observes every fixed slot; any unsupported root or observation refuses the whole collection.
    pub(crate) fn collect(
        kernel: &'kernel Procfs,
        additional_roots: &[PathBuf],
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, CatalogError> {
        let mut selections = super::super::selections::CatalogSelections::new(kernel);
        Self::collect_with(
            additional_roots,
            deadline,
            cancel,
            |slot| {
                Ok(SystemPathMetadata::open_in_catalog(
                    slot.literal()?,
                    &mut selections,
                    deadline,
                    cancel,
                )?)
            },
            || {},
        )
    }

    fn collect_with(
        additional_roots: &[PathBuf],
        deadline: Instant,
        cancel: &CancellationToken,
        mut observe: impl FnMut(
            InstallationSlot,
        ) -> Result<SystemPathMetadata<'static, 'kernel>, CatalogError>,
        after_collection: impl FnOnce(),
    ) -> Result<Self, CatalogError> {
        checkpoint(deadline, cancel)?;
        if !additional_roots.is_empty() {
            return Err(CatalogError::UnsupportedBuiltinRoots);
        }
        let mut slots = Vec::new();
        for slot in installation_plan::slots() {
            checkpoint(deadline, cancel)?;
            let observation = observe(slot)?;
            let object = validate(slot, &observation, deadline, cancel)?;
            require_distinct_programs(&slots, slot.program(), object)?;
            slots.try_reserve(1)?;
            slots.push(ObservedSlot {
                slot,
                observation,
                object,
            });
        }
        let slots = slots.try_into().map_err(|_| CatalogError::IncompletePlan)?;
        let catalog = Self { slots };
        after_collection();
        catalog.recheck(deadline, cancel)?;
        Ok(catalog)
    }

    /// Borrows every lookup in the plan's original program and directory order, including absences.
    pub(crate) const fn slots(&self) -> &[ObservedSlot<'kernel>] {
        &self.slots
    }

    /// Revalidates all original metadata and physical identities without regrouping or adoption.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), CatalogError> {
        self.recheck_controlled(VerificationControl::bounded(deadline, cancel))
    }

    fn recheck_controlled(&self, control: VerificationControl<'_>) -> Result<(), CatalogError> {
        control.checkpoint()?;
        self.slots[0]
            .observation
            .original
            .graph()
            .kernel
            .recheck_installation_catalog(self, control)
    }
}

fn validate(
    slot: InstallationSlot,
    observation: &SystemPathMetadata<'_, '_>,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Option<ObjectId>, CatalogError> {
    observation
        .original
        .graph()
        .kernel
        .observe_installation_slot(
            &SlotMetadata::new(slot, observation),
            VerificationControl::bounded(deadline, cancel),
        )
}

#[cfg(test)]
fn validate_with_read(
    slot: InstallationSlot,
    observation: &SystemPathMetadata<'_, '_>,
    deadline: Instant,
    cancel: &CancellationToken,
    check_read: impl FnOnce(&SystemPathMetadata<'_, '_>) -> Result<(), SystemPathError>,
) -> Result<Option<ObjectId>, CatalogError> {
    if observation.source().as_str() != slot.literal()?.as_str() {
        return Err(CatalogError::Changed);
    }
    match slot.program().metadata_class() {
        MetadataClass::Read => check_read(observation)?,
        MetadataClass::DenyOnly => observation.recheck(deadline, cancel)?,
    }
    if let Some(canonical) = observation.canonical_path() {
        require_filename(slot.program(), canonical)?;
    }
    let object = match &observation.original {
        OriginalPath::Present { path, .. } => {
            let stat = rustix::fs::fstat(path.final_entry.descriptor()).map_err(io::Error::from)?;
            Some(ObjectId {
                device: stat.st_dev,
                inode: stat.st_ino,
            })
        }
        OriginalPath::Missing(_) => None,
    };
    observation.recheck(deadline, cancel)?;
    Ok(object)
}

fn require_filename(program: Program, canonical: &Path) -> Result<(), CatalogError> {
    let name = canonical
        .file_name()
        .ok_or(CatalogError::UnsupportedBuiltinInstallation)?;
    if name == program.name() || (program == Program::Which && name == "which.debianutils") {
        Ok(())
    } else {
        Err(CatalogError::UnsupportedBuiltinInstallation)
    }
}

fn require_distinct_programs(
    slots: &[ObservedSlot<'_>],
    program: Program,
    object: Option<ObjectId>,
) -> Result<(), CatalogError> {
    if let Some(object) = object
        && slots
            .iter()
            .any(|slot| slot.object == Some(object) && slot.slot.program() != program)
    {
        return Err(CatalogError::UnsupportedBuiltinInstallation);
    }
    Ok(())
}

fn checkpoint(deadline: Instant, cancel: &CancellationToken) -> Result<(), CatalogError> {
    if cancel.is_cancelled() {
        Err(CatalogError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(CatalogError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
