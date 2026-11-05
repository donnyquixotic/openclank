//! Native protection predicates never turn unknown access semantics into authority.

use std::io;

use super::IdentityError;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(not(target_os = "linux"), test))]
mod unsupported;

#[cfg(target_os = "linux")]
/// The captured native principal for this platform's binding protection checks.
pub(crate) type InvocationUser = linux::InvocationUser;
#[cfg(not(target_os = "linux"))]
/// The captured native principal for this platform's binding protection checks.
pub(crate) type InvocationUser = unsupported::InvocationUser;

/// Why a held binding namespace or file cannot prove its required private protection.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported backends cannot report supported native profile failures"
    )
)]
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProtectionError {
    #[error("binding protection requires a different native object kind")]
    WrongKind,
    #[error("binding object is not owned by the invocation user")]
    WrongOwner,
    #[error("binding object does not have the required private access mode")]
    InsecureAccess,
    #[error("binding file requires exactly one native hard link")]
    MultipleLinks,
    #[error("retired authority file still has native hard links")]
    RetiredFileLinked,
    #[error("native binding protection is unsupported")]
    UnsupportedProtection,
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
}
