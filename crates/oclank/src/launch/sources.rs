//! The start guard of a build that does not activate user policy sources
//! yet. Such a build runs under the built-in policy alone, so it must not
//! start where a user wrote restrictions it would silently ignore: any
//! rules file in the data directory, or the worktree's Project
//! configuration, refuses the start, and so does any lookup that cannot
//! rule one out. Until the worktree root is discovered at launch, every
//! directory from the launch directory up counts as a possible root. The
//! guard is no authority; it only refuses.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The data directory's namespace of rules sources.
const RULES: &str = "rules";

/// A user policy source exists, or its absence cannot be established.
#[derive(Debug, thiserror::Error)]
#[error(
    "{} holds or may hold user policy, which this build does not activate yet; rename it, or use a build that activates policy sources",
    .0.display()
)]
pub(crate) struct SourcesNotYetActivated(PathBuf);

/// What a lookup found at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    /// A file, a link, or any other kind.
    Other,
}

/// The file system as the guard looks it up; tests inject failures.
trait Lookup {
    /// What `path` names, following every link.
    fn follow(&self, path: &Path) -> io::Result<Entry>;
    /// What `path` names itself, a final link included.
    fn no_follow(&self, path: &Path) -> io::Result<Entry>;
    /// The names of a directory's entries.
    fn names(&self, dir: &Path) -> io::Result<Vec<OsString>>;
}

/// The native file system.
struct Native;

impl Lookup for Native {
    fn follow(&self, path: &Path) -> io::Result<Entry> {
        fs::metadata(path).map(|metadata| entry(&metadata))
    }

    fn no_follow(&self, path: &Path) -> io::Result<Entry> {
        fs::symlink_metadata(path).map(|metadata| entry(&metadata))
    }

    fn names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    }
}

fn entry(metadata: &fs::Metadata) -> Entry {
    if metadata.is_dir() {
        Entry::Directory
    } else {
        Entry::Other
    }
}

/// Refuses unless `<data>/rules` holds no `*.toml` entry and no directory
/// from `cwd` up holds `.oclank/config.toml`, none looked up through a
/// final symbolic link.
pub(crate) fn refuse_unactivated(data: &Path, cwd: &Path) -> Result<(), SourcesNotYetActivated> {
    refuse_with(&Native, data, cwd)
}

fn refuse_with(
    lookup: &impl Lookup,
    data: &Path,
    cwd: &Path,
) -> Result<(), SourcesNotYetActivated> {
    // A `..` after a directory that does not exist yet would later name a
    // directory this guard never examined, once that directory is created.
    for path in [data, cwd] {
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(SourcesNotYetActivated(path.to_path_buf()));
        }
    }
    holds_no_rules(lookup, &data.join(RULES))?;
    cwd.ancestors()
        .try_for_each(|dir| is_absent(lookup, &dir.join(".oclank").join("config.toml")))
}

/// A rules namespace that is absent, or a real directory with no entry
/// named like a rules file. Anything else might hold rules.
fn holds_no_rules(lookup: &impl Lookup, rules: &Path) -> Result<(), SourcesNotYetActivated> {
    let refused = || SourcesNotYetActivated(rules.to_path_buf());
    match lookup.no_follow(rules) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => really_absent(lookup, rules),
        Ok(Entry::Directory) => {
            let names = lookup.names(rules).map_err(|_| refused())?;
            if names
                .iter()
                .any(|name| is_rules_name(name.as_encoded_bytes()))
            {
                return Err(refused());
            }
            Ok(())
        }
        Ok(Entry::Other) | Err(_) => Err(refused()),
    }
}

/// Whether an entry is named as a rules file is, in any case.
fn is_rules_name(name: &[u8]) -> bool {
    name.len() >= b".toml".len()
        && name[name.len() - b".toml".len()..].eq_ignore_ascii_case(b".toml")
}

/// An entry that does not exist in any form, a dangling link included.
fn is_absent(lookup: &impl Lookup, path: &Path) -> Result<(), SourcesNotYetActivated> {
    match lookup.no_follow(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => really_absent(lookup, path),
        Ok(_) | Err(_) => Err(SourcesNotYetActivated(path.to_path_buf())),
    }
}

/// Whether a not-found `path` is really absent. Its nearest existing
/// ancestor must be a directory, and every ancestor on the way must be
/// missing outright, not a dangling link that hides an entry.
fn really_absent(lookup: &impl Lookup, path: &Path) -> Result<(), SourcesNotYetActivated> {
    let refused = || SourcesNotYetActivated(path.to_path_buf());
    for ancestor in path.ancestors().skip(1) {
        match lookup.follow(ancestor) {
            Ok(Entry::Directory) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match lookup.no_follow(ancestor) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Ok(_) | Err(_) => return Err(refused()),
                }
            }
            Ok(Entry::Other) | Err(_) => return Err(refused()),
        }
    }
    Err(refused())
}

#[cfg(test)]
mod tests;
