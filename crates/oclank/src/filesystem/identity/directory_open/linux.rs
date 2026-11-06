//! Linux directory metadata and readable handles are selected by single safe native open calls.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{Mode, OFlags};
use rustix::path::Arg;

use crate::filesystem::Directory;

const METADATA: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

pub(super) fn ambient(path: &Path) -> io::Result<Directory> {
    open(&rustix::fs::CWD, path, METADATA).map(directory)
}

pub(super) fn child(parent: &Directory, name: &OsStr) -> io::Result<Directory> {
    open(&parent.0, Path::new(name), METADATA | OFlags::NOFOLLOW).map(directory)
}

pub(super) fn followed_child(
    parent: &cap_std::fs::Dir,
    name: &OsStr,
) -> io::Result<cap_std::fs::Dir> {
    open(parent, Path::new(name), METADATA)
        .map(directory)
        .map(|selected| selected.0)
}

pub(super) fn nofollow_child(
    parent: &cap_std::fs::Dir,
    name: &OsStr,
) -> io::Result<cap_std::fs::Dir> {
    open(parent, Path::new(name), METADATA | OFlags::NOFOLLOW)
        .map(directory)
        .map(|selected| selected.0)
}

pub(super) fn parent(child: &Directory) -> io::Result<Directory> {
    open(&child.0, Path::new(".."), METADATA).map(directory)
}

pub(super) fn readable(directory: &Directory) -> io::Result<cap_std::fs::File> {
    open(
        &directory.0,
        Path::new("."),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
    )
    .map(std::fs::File::from)
    .map(cap_std::fs::File::from_std)
}

fn directory(fd: OwnedFd) -> Directory {
    Directory(cap_std::fs::Dir::from_std_file(fd.into()))
}

fn open(fd: &impl AsFd, path: &Path, flags: OFlags) -> io::Result<OwnedFd> {
    path.into_with_c_str(|path| {
        #[cfg(test)]
        super::counter::record();
        rustix::fs::openat(fd, path, flags, Mode::empty())
    })
    .map_err(io::Error::from)
}
