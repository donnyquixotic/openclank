//! The access a replacement gives: captured from the original as its
//! owner, group, permission bits and access ACL, and given to the
//! temporary in one final call. When the process owns the file and can
//! give its group, the replacement's access is exactly the original's;
//! otherwise its permission bits are copied as Claude Code does (D71
//! residual W6), and no access list is carried.

use std::fs::File;
use std::io;
use std::time::Instant;

use rustix::fs::Mode;
use tokio_util::sync::CancellationToken;

use super::super::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::procfs::Procfs;

/// The extended attribute that holds a file's POSIX access ACL.
const ACCESS_ACL: &str = "system.posix_acl_access";

/// The largest access ACL value carried, in bytes.
const MAX_ACL_BYTES: usize = 64 * 1024;

/// The original's access, as a replacement is to have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Access {
    owner: u32,
    group: u32,
    /// Set-id and sticky bits included.
    permissions: u32,
    /// The access ACL's raw value; `None` when the file has none.
    acl: Option<Vec<u8>>,
}

/// How a replacement's access was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Given {
    /// A new file, with the process defaults.
    Default,
    /// Exactly the original's: group, bits and access ACL.
    Exact,
    /// The original's permission bits on the invoking user's file, its
    /// group or access ACL not kept.
    Copied,
}

impl SelectedRegular<'_, '_> {
    /// The selected file's access, read through the engine's own reopened
    /// descriptor.
    ///
    /// # Errors
    ///
    /// Returns [`SelectionError`] when the file could not be reopened or
    /// its access list read.
    pub(crate) fn access(
        &self,
        kernel: &Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Access, SelectionError> {
        let (owner, group) = self.ownership();
        let acl = self.with_reader(kernel, deadline, cancel, |file| {
            let mut value = vec![0_u8; MAX_ACL_BYTES];
            match rustix::fs::fgetxattr(&*file, ACCESS_ACL, &mut value[..]) {
                Ok(length) => {
                    value.truncate(length);
                    Ok(Some(value))
                }
                Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(None),
                Err(error) => Err(SelectionError::Io(error.into())),
            }
        })?;
        Ok(Access {
            owner,
            group,
            permissions: self.permissions(),
            acl,
        })
    }
}

impl Access {
    /// Gives `file`, created private to this process, this access: its
    /// group, then no inherited access list, then the final access in one
    /// call, so no intermediate state grants anyone anything.
    pub(super) fn give(&self, file: &File) -> io::Result<Given> {
        let created = rustix::fs::fstat(file)?;
        let group_kept = created.st_gid == self.group
            || match rustix::fs::fchown(file, None, Some(rustix::fs::Gid::from_raw(self.group))) {
                Ok(()) => true,
                Err(rustix::io::Errno::PERM) => false,
                Err(error) => return Err(error.into()),
            };
        match rustix::fs::fremovexattr(file, ACCESS_ACL) {
            Ok(()) | Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => {}
            Err(error) => return Err(error.into()),
        }
        let exact = created.st_uid == self.owner && group_kept;
        let given = match (&self.acl, exact) {
            (Some(acl), true) => {
                match rustix::fs::fsetxattr(file, ACCESS_ACL, acl, rustix::fs::XattrFlags::empty())
                {
                    Ok(()) => Given::Exact,
                    Err(rustix::io::Errno::NOTSUP | rustix::io::Errno::PERM) => Given::Copied,
                    Err(error) => return Err(error.into()),
                }
            }
            (None, true) => Given::Exact,
            (_, false) => Given::Copied,
        };
        // After an access list, the bits it implies are these already, so
        // this sets only the set-id and sticky bits; a bit the process may
        // not set is cleared by the kernel, which only narrows.
        rustix::fs::fchmod(file, Mode::from_raw_mode(self.permissions))?;
        Ok(given)
    }
}
