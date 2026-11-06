//! Native identity directory opens have explicit syscall boundaries without changing their owning proofs.

use std::ffi::OsStr;
use std::io;
use std::path::Path;

use crate::filesystem::Directory;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod other;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(not(target_os = "linux"))]
use other as platform;

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod counter;

/// Opens an ambient directory with native alias following; selection proofs remain with the caller.
pub(crate) fn ambient(path: &Path) -> io::Result<Directory> {
    platform::ambient(path)
}

/// Opens one child directory without following its final symbolic link.
pub(crate) fn child(parent: &Directory, name: &OsStr) -> io::Result<Directory> {
    platform::child(parent, name)
}

/// Opens a kernel-owned directory component while following its final link.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn followed_child(
    parent: &cap_std::fs::Dir,
    name: &OsStr,
) -> io::Result<cap_std::fs::Dir> {
    linux::followed_child(parent, name)
}

/// Opens a kernel-owned directory component without following its final link.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn nofollow_child(
    parent: &cap_std::fs::Dir,
    name: &OsStr,
) -> io::Result<cap_std::fs::Dir> {
    linux::nofollow_child(parent, name)
}

/// Opens the physical parent relative to the held original child.
pub(crate) fn parent(child: &Directory) -> io::Result<Directory> {
    platform::parent(child)
}

/// Opens a nontruncating readable directory handle; the caller checks original-object agreement.
pub(crate) fn readable(directory: &Directory) -> io::Result<cap_std::fs::File> {
    platform::readable(directory)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
