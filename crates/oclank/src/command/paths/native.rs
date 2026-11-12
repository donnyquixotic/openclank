//! Ordinary component traversal follows links before parent steps and appends missing suffixes.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// A missing remainder is distinct from an existing target for the floor's root-path predicate.
pub(super) struct ResolvedPath {
    pub(super) path: PathBuf,
    pub(super) presence: Presence,
}

/// How traversal ended, without claiming a missing remainder was observed component by component.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::command) enum Presence {
    Existing,
    Missing,
}

enum Step {
    Root,
    Directory,
    Parent,
    Name(OsString),
}

/// Normalizes an absolute spelling without resolving symbolic links.
pub(super) fn lexical(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut normal = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            Component::Normal(name) => normal.push(name),
            Component::Prefix(_) => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok(normal)
}

/// Reuses the first bare-name observation; retained values survive resolution errors.
pub(super) fn resolve(
    worktree: &Path,
    candidate: &Path,
    mut initial: Option<io::Result<fs::Metadata>>,
    values: &mut Vec<PathBuf>,
) -> io::Result<ResolvedPath> {
    let mut pending = steps(candidate)?;
    let mut current = worktree.to_owned();
    let mut directory = true;
    let mut links = 0;
    while let Some(step) = pending.pop_front() {
        match step {
            Step::Root => {
                current = PathBuf::from("/");
                directory = true;
            }
            Step::Directory => require_directory(directory)?,
            Step::Parent => {
                require_directory(directory)?;
                current.pop();
            }
            Step::Name(name) => {
                require_directory(directory)?;
                let next = current.join(name);
                values.push(next.clone());
                let observation = initial
                    .take()
                    .unwrap_or_else(|| fs::symlink_metadata(&next));
                let metadata = match observation {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        let complete = append(next, &pending);
                        let path = lexical(&complete)?;
                        values.push(complete);
                        return Ok(ResolvedPath {
                            path,
                            presence: Presence::Missing,
                        });
                    }
                    Err(error) => return Err(error),
                };
                if metadata.file_type().is_symlink() {
                    links += 1;
                    if links > 40 {
                        return Err(rustix::io::Errno::LOOP.into());
                    }
                    let target = fs::read_link(&next)?;
                    values.push(append(current.join(&target), &pending));
                    let mut target_steps = steps(&target)?;
                    values.push(target);
                    target_steps.append(&mut pending);
                    pending = target_steps;
                } else {
                    directory = metadata.is_dir();
                    current = next;
                }
            }
        }
    }
    Ok(ResolvedPath {
        path: current,
        presence: Presence::Existing,
    })
}

fn require_directory(directory: bool) -> io::Result<()> {
    if directory {
        Ok(())
    } else {
        Err(io::ErrorKind::NotADirectory.into())
    }
}

fn steps(path: &Path) -> io::Result<VecDeque<Step>> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut steps = path
        .components()
        .map(|component| {
            Ok(match component {
                Component::RootDir => Step::Root,
                Component::CurDir => Step::Directory,
                Component::ParentDir => Step::Parent,
                Component::Normal(name) => Step::Name(name.to_owned()),
                Component::Prefix(_) => return Err(io::ErrorKind::InvalidInput.into()),
            })
        })
        .collect::<io::Result<VecDeque<_>>>()?;
    if bytes.ends_with(b"/") || bytes.ends_with(b"/.") {
        steps.push_back(Step::Directory);
    }
    Ok(steps)
}

fn append(mut path: PathBuf, steps: &VecDeque<Step>) -> PathBuf {
    for step in steps {
        path.push(match step {
            Step::Root => std::ffi::OsStr::new("/"),
            Step::Directory => std::ffi::OsStr::new("."),
            Step::Parent => std::ffi::OsStr::new(".."),
            Step::Name(name) => name,
        });
    }
    path
}

#[cfg(test)]
mod tests;
