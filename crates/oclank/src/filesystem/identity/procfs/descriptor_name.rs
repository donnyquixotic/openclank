//! Bounded kernel descriptor names retain native bytes without granting object or pathname authority.

use std::collections::TryReserveError;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Instant;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use tokio_util::sync::CancellationToken;

use super::{IdentityError, Procfs, ProcfsError, VerificationControl};

/// Fixed query failures retain native error kinds without source names or library chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum DescriptorNameError {
    #[error("native descriptor-name evidence is unsupported")]
    Unsupported,
    #[error("original descriptor-name evidence changed")]
    Changed,
    #[error("descriptor-name evidence has the wrong kernel object kind")]
    WrongKind,
    #[error("descriptor-name query was cancelled")]
    Cancelled,
    #[error("descriptor-name query exceeded its deadline")]
    TimedOut,
    #[error("descriptor-name query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("kernel table evidence cannot supply a descriptor name")]
    Table,
    #[error("kernel descriptor name is not an absolute native path")]
    Unrepresentable,
    #[error("kernel descriptor name exceeds its byte bound")]
    TooLong,
    #[error("descriptor-name storage is unavailable")]
    Storage,
}

impl From<ProcfsError> for DescriptorNameError {
    fn from(error: ProcfsError) -> Self {
        match error {
            ProcfsError::Unsupported => Self::Unsupported,
            ProcfsError::Changed => Self::Changed,
            ProcfsError::WrongKind => Self::WrongKind,
            ProcfsError::Cancelled => Self::Cancelled,
            ProcfsError::TimedOut => Self::TimedOut,
            ProcfsError::Io(error) => Self::from(error),
            ProcfsError::Table(_) => Self::Table,
        }
    }
}

impl From<io::Error> for DescriptorNameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<IdentityError> for DescriptorNameError {
    fn from(error: IdentityError) -> Self {
        Self::from(ProcfsError::from(error))
    }
}

impl From<TryReserveError> for DescriptorNameError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

impl Procfs {
    /// Reads a held descriptor's kernel name through the original verified invocation FD directory.
    ///
    /// Returns lossless native bytes without opening the target for content. A kernel name
    /// does not prove it still selects this object, its kind, executable access or admission.
    /// Callers must separately prove original selection/name/object agreement before use.
    pub(crate) fn descriptor_name(
        &self,
        fd: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<PathBuf, DescriptorNameError> {
        self.descriptor_name_controlled(fd, VerificationControl::bounded(deadline, cancel))
    }

    /// Queries the original kernel name using the enclosing identity operation's controls.
    pub(in crate::filesystem::identity) fn descriptor_name_controlled(
        &self,
        fd: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<PathBuf, DescriptorNameError> {
        observe_name(
            || self.read_descriptor_name(fd, control),
            || {
                self.recheck_controlled(control)
                    .map_err(DescriptorNameError::from)
            },
            || Ok(control.checkpoint()?),
        )
    }

    /// Reads bounded name bytes while the enclosing owner guards original procfs provenance.
    pub(super) fn read_descriptor_name(
        &self,
        fd: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<PathBuf, DescriptorNameError> {
        read_name(|buffer| {
            Ok(control.query(|| {
                rustix::fs::readlinkat_raw(
                    &self.descriptors,
                    rustix::path::DecInt::from_fd(fd).as_str(),
                    buffer,
                )
                .map_err(io::Error::from)
            })?)
        })
    }
}

fn read_name(
    read: impl FnOnce(&mut [u8]) -> Result<usize, DescriptorNameError>,
) -> Result<PathBuf, DescriptorNameError> {
    let mut buffer = [0; MAX_IDENTITY_PATH_BYTES + 1];
    let length = read(&mut buffer)?;
    decode_name(buffer.get(..length).ok_or(DescriptorNameError::TooLong)?)
}

fn observe_name(
    read: impl FnOnce() -> Result<PathBuf, DescriptorNameError>,
    mut recheck: impl FnMut() -> Result<(), DescriptorNameError>,
    mut checkpoint: impl FnMut() -> Result<(), DescriptorNameError>,
) -> Result<PathBuf, DescriptorNameError> {
    checkpoint()?;
    recheck()?;
    checkpoint()?;
    let name = read()?;
    checkpoint()?;
    recheck()?;
    checkpoint()?;
    Ok(name)
}

fn decode_name(bytes: &[u8]) -> Result<PathBuf, DescriptorNameError> {
    if bytes.len() > MAX_IDENTITY_PATH_BYTES {
        return Err(DescriptorNameError::TooLong);
    }
    if !bytes.starts_with(b"/") || bytes.contains(&0) {
        return Err(DescriptorNameError::Unrepresentable);
    }
    let mut owned = Vec::new();
    owned.try_reserve_exact(bytes.len())?;
    owned.extend_from_slice(bytes);
    Ok(PathBuf::from(OsString::from_vec(owned)))
}

#[cfg(test)]
mod tests;
