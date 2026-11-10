//! Missing names are distinguished from dangling links before bounded source reads.

use std::io;
use std::path::Path;

use oclank_core::permissions::{MAX_POLICY_SOURCE_BYTES, SourceKind};

use super::{Filesystem, Kind, ReadError, ReadProblem, Scope, failure};

pub(super) fn source(
    fs: &impl Filesystem,
    path: &Path,
    follow: bool,
    kind: SourceKind,
) -> Result<Option<Vec<u8>>, ReadError> {
    if !file(fs, path, follow, kind)? {
        return Ok(None);
    }
    bytes(fs, path, follow, kind).map(Some)
}

pub(super) fn file(
    fs: &impl Filesystem,
    path: &Path,
    follow: bool,
    kind: SourceKind,
) -> Result<bool, ReadError> {
    match present(fs, path, follow, kind)? {
        None => Ok(false),
        Some(Kind::File) => Ok(true),
        Some(Kind::Directory | Kind::Link | Kind::Other) => Err(ReadError {
            kind,
            problem: ReadProblem::WrongKind,
        }),
    }
}

pub(super) fn bytes(
    fs: &impl Filesystem,
    path: &Path,
    follow: bool,
    kind: SourceKind,
) -> Result<Vec<u8>, ReadError> {
    let bytes = fs
        .read(path, follow)
        .map_err(|error| failure(kind, &error))?;
    if bytes.len() > MAX_POLICY_SOURCE_BYTES {
        return Err(ReadError {
            kind,
            problem: ReadProblem::TooLarge,
        });
    }
    Ok(bytes)
}

pub(super) fn directory(
    fs: &impl Filesystem,
    path: &Path,
    follow: bool,
    kind: SourceKind,
) -> Result<bool, ReadError> {
    match present(fs, path, follow, kind)? {
        None => Ok(false),
        Some(Kind::Directory) => Ok(true),
        Some(Kind::File | Kind::Link | Kind::Other) => Err(ReadError {
            kind,
            problem: ReadProblem::WrongKind,
        }),
    }
}

fn present(
    fs: &impl Filesystem,
    path: &Path,
    follow: bool,
    kind: SourceKind,
) -> Result<Option<Kind>, ReadError> {
    match fs.kind(path, false) {
        Ok(Kind::Link) if follow => fs
            .kind(path, true)
            .map(Some)
            .map_err(|error| failure(kind, &error)),
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            missing(fs, path, kind)?;
            Ok(None)
        }
        Err(error) => Err(failure(kind, &error)),
    }
}

fn missing(fs: &impl Filesystem, path: &Path, kind: SourceKind) -> Result<(), ReadError> {
    for ancestor in path.ancestors().skip(1) {
        match fs.kind(ancestor, false) {
            Ok(Kind::Directory) => return Ok(()),
            Ok(Kind::Link) => {
                return match fs.kind(ancestor, true) {
                    Ok(Kind::Directory) => Ok(()),
                    Ok(_) => Err(ReadError {
                        kind,
                        problem: ReadProblem::WrongKind,
                    }),
                    Err(error) => Err(failure(kind, &error)),
                };
            }
            Ok(Kind::File | Kind::Other) => {
                return Err(ReadError {
                    kind,
                    problem: ReadProblem::WrongKind,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failure(kind, &error)),
        }
    }
    Err(ReadError {
        kind,
        problem: ReadProblem::WrongKind,
    })
}

pub(super) fn outside(
    path: &Path,
    data: &Path,
    scope: Option<&Scope<'_>>,
    kind: SourceKind,
) -> Result<(), ReadError> {
    if let Some(scope) = scope
        && !path.starts_with(data)
        && (path.starts_with(scope.repository) || path.starts_with(scope.worktree))
    {
        return Err(ReadError {
            kind,
            problem: ReadProblem::InsideWorktree,
        });
    }
    Ok(())
}
