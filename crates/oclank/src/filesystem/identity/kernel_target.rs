//! Kernel-selected executable endpoints remain separate from complete original alias and authority proofs.

use std::collections::TryReserveError;
use std::ffi::OsString;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use rustix::fs::{Mode, OFlags};
use rustix::path::Arg;
use tokio_util::sync::CancellationToken;

use super::executable::{ExecutableMetadata, ExecutableMetadataError};
use super::native::control::VerificationControl;
use super::{IdentityError, VerificationError};

mod frame;
use super::procfs::Procfs;
use super::procfs::descriptor_name::DescriptorNameError;

/// Fixed target failures never retain input paths or library error chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum KernelTargetError {
    #[error("kernel executable lookup requires an absolute native path without NUL")]
    Invalid,
    #[error("kernel executable input exceeds its byte bound")]
    TooLong,
    #[error("kernel executable input storage is unavailable")]
    Storage,
    #[error("initial kernel executable lookup found no target; ordinary absence is unproved")]
    SourceMissing,
    #[error("original kernel executable target changed")]
    Changed,
    #[error("kernel executable lookup failed: {0:?}")]
    Lookup(io::ErrorKind),
    #[error("kernel executable metadata failed: {0}")]
    Metadata(ExecutableMetadataError),
    #[error("kernel executable name query failed: {0}")]
    Kernel(DescriptorNameError),
    #[error("kernel executable query was cancelled")]
    Cancelled,
    #[error("kernel executable query exceeded its deadline")]
    TimedOut,
}

impl From<TryReserveError> for KernelTargetError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

impl From<ExecutableMetadataError> for KernelTargetError {
    fn from(error: ExecutableMetadataError) -> Self {
        match error {
            ExecutableMetadataError::Cancelled => Self::Cancelled,
            ExecutableMetadataError::TimedOut => Self::TimedOut,
            other => Self::Metadata(other),
        }
    }
}

impl From<DescriptorNameError> for KernelTargetError {
    fn from(error: DescriptorNameError) -> Self {
        match error {
            DescriptorNameError::Cancelled => Self::Cancelled,
            DescriptorNameError::TimedOut => Self::TimedOut,
            other => Self::Kernel(other),
        }
    }
}

impl From<IdentityError> for KernelTargetError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Io(error) => Self::Lookup(error.kind()),
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            IdentityError::Verification(VerificationError::Storage) => Self::Storage,
            IdentityError::UnsupportedNativeIdentity
            | IdentityError::Unrepresentable
            | IdentityError::InvalidName
            | IdentityError::Changed
            | IdentityError::Verification(
                VerificationError::Cycle | VerificationError::MissingDependency,
            ) => Self::Changed,
        }
    }
}

/// An original absolute lookup's held executable object, name and effective-access observation.
///
/// This endpoint reference does not retain each alias or parent. A selecting walk must separately
/// prove those original relationships and the namespace/installation profile before source use.
pub(crate) struct KernelTarget<'kernel> {
    source: PathBuf,
    kernel: &'kernel Procfs,
    descriptor: OwnedFd,
    canonical: PathBuf,
    metadata: ExecutableMetadata,
}

#[derive(Clone, Copy)]
enum LookupStage {
    Initial,
    Recheck,
}

impl<'kernel> KernelTarget<'kernel> {
    /// Follows the native absolute lookup using only a metadata descriptor, never target content.
    ///
    /// `SourceMissing` describes only the first lookup, including dangling aliases; it supplies
    /// no ordinary-component absence. Native loops and other query failures remain errors.
    pub(crate) fn open(
        path: &Path,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, KernelTargetError> {
        Self::open_with(path, kernel, deadline, cancel, lookup)
    }

    /// Performs the same fixed whole-input capture using the enclosing operation's controls.
    pub(in crate::filesystem::identity) fn open_under_control(
        path: &Path,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<Self, KernelTargetError> {
        Self::open_controlled(path, kernel, control, lookup)
    }

    fn open_with(
        path: &Path,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        select: impl FnOnce(&Path) -> rustix::io::Result<OwnedFd>,
    ) -> Result<Self, KernelTargetError> {
        Self::open_controlled(
            path,
            kernel,
            VerificationControl::bounded(deadline, cancel),
            select,
        )
    }

    fn open_controlled(
        path: &Path,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
        select: impl FnOnce(&Path) -> rustix::io::Result<OwnedFd>,
    ) -> Result<Self, KernelTargetError> {
        control.checkpoint()?;
        let source = retain_source(path)?;
        let descriptor = control.query_owner(|| {
            select(&source).map_err(|error| lookup_error(error, LookupStage::Initial))
        })?;
        let metadata = ExecutableMetadata::observe_controlled(&descriptor, control)?;
        let canonical = kernel.descriptor_name_controlled(&descriptor, control)?;
        let target = Self {
            source,
            kernel,
            descriptor,
            canonical,
            metadata,
        };
        kernel.recheck_target(&target, control)?;
        Ok(target)
    }

    /// Borrows a raw native endpoint name, before source grammar, credential or origin checks.
    pub(crate) fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    /// Compares another held endpoint with this original object, name and executable metadata.
    pub(crate) fn check_endpoint(
        &self,
        descriptor: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), KernelTargetError> {
        self.check_endpoint_controlled(descriptor, VerificationControl::bounded(deadline, cancel))
    }

    /// Repeats the original absolute lookup without adopting changed or newly missing targets.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), KernelTargetError> {
        self.kernel
            .recheck_target(self, VerificationControl::bounded(deadline, cancel))
    }
}

fn lookup(path: &Path) -> rustix::io::Result<OwnedFd> {
    path.into_with_c_str(|path| {
        #[cfg(test)]
        super::directory_open::counter::record_entry();
        rustix::fs::openat(
            rustix::fs::CWD,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
        )
    })
}

fn lookup_error(error: rustix::io::Errno, stage: LookupStage) -> KernelTargetError {
    match (error, stage) {
        (rustix::io::Errno::NOENT, LookupStage::Initial) => KernelTargetError::SourceMissing,
        (rustix::io::Errno::NOENT, LookupStage::Recheck) => KernelTargetError::Changed,
        (error, LookupStage::Initial | LookupStage::Recheck) => {
            KernelTargetError::Lookup(io::Error::from(error).kind())
        }
    }
}

fn retain_source(path: &Path) -> Result<PathBuf, KernelTargetError> {
    let bytes = path.as_os_str().as_bytes();
    if !path.is_absolute() || bytes.contains(&0) {
        return Err(KernelTargetError::Invalid);
    }
    if bytes.len() > MAX_IDENTITY_PATH_BYTES {
        return Err(KernelTargetError::TooLong);
    }
    let mut source = OsString::new();
    source.try_reserve_exact(bytes.len())?;
    source.push(path);
    Ok(PathBuf::from(source))
}

#[cfg(test)]
mod tests;
