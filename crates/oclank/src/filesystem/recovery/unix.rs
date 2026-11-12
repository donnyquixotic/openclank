//! No-follow directory walks and complete reads supply conservative Unix recovery observations.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path};

use cap_std::fs::{Metadata, MetadataExt};
use oclank_core::record::{ContentHash, Inspected, Mode};
use oclank_core::tools::MAX_EDIT_BYTES;

use crate::filesystem::{Directory, identity::directory_open};

pub(super) fn inspect(worktree: &str, path: &str) -> io::Result<Inspected> {
    acquire(Path::new(worktree), Path::new(path), read)
}

fn read(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_EDIT_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn acquire(
    worktree: &Path,
    path: &Path,
    read: impl FnOnce(&File) -> io::Result<Vec<u8>>,
) -> io::Result<Inspected> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = directory(worktree)?;
    let original = root.0.dir_metadata()?;
    let observed = target(&root, path, read)?;
    let current = directory(worktree)?.0.dir_metadata()?;
    if original.dev() != current.dev() || original.ino() != current.ino() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(observed)
}

fn directory(path: &Path) -> io::Result<Directory> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut root = Directory::open(Path::new("/"))?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        root = directory_open::child(&root, name)?;
    }
    Ok(root)
}

fn parent<'a>(root: &Directory, path: &'a Path) -> io::Result<(Directory, &'a OsStr)> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut directory = Directory(root.0.try_clone()?);
    if let Some(parent) = path.parent() {
        for part in parent.components() {
            match part {
                Component::Normal(name) => directory = directory_open::child(&directory, name)?,
                Component::CurDir => {}
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
        }
    }
    Ok((directory, name))
}

fn target(
    root: &Directory,
    path: &Path,
    read: impl FnOnce(&File) -> io::Result<Vec<u8>>,
) -> io::Result<Inspected> {
    let opened = parent(root, path).and_then(|(dir, name)| {
        let named = dir.0.symlink_metadata(name)?;
        Ok((dir, name, named))
    });
    let (dir, name, named) = match opened {
        Ok(opened) => opened,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Inspected::Absent),
        Err(error) => return Err(error),
    };
    if !named.is_file() || named.len() > MAX_EDIT_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file = dir.open_regular(Path::new(name))?;
    let before = Metadata::from_file(&file)?;
    if !unchanged(&named, &before) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let bytes = read(&file)?;
    let after = Metadata::from_file(&file)?;
    let (current, name) = parent(root, path)?;
    let named = current.0.symlink_metadata(name)?;
    if bytes.len() as u64 != before.len()
        || bytes.len() as u64 > MAX_EDIT_BYTES
        || !named.is_file()
        || !unchanged(&before, &after)
        || !unchanged(&before, &named)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Inspected::File {
        hash: ContentHash::of(&bytes),
        mode: if before.mode() & 0o100 != 0 {
            Mode::Executable
        } else {
            Mode::Regular
        },
    })
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mode() == b.mode()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
