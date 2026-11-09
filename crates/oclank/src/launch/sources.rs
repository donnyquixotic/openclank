//! The start guard of a build that does not activate user policy sources
//! yet. Such a build runs under the built-in policy alone, so it must not
//! start where a user wrote restrictions it would silently ignore: any
//! rules file in the data directory, or the worktree's Project
//! configuration, refuses the start, and so does any lookup that cannot
//! rule one out. The guard is no authority; it only refuses.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The data directory's namespace of rules sources.
const RULES: &str = "rules";

/// A user policy source exists, or its absence cannot be established.
#[derive(Debug, thiserror::Error)]
#[error(
    "{} holds or may hold user policy, which this build does not activate yet; rename it, or use a build that activates policy sources",
    .0.display()
)]
pub(crate) struct SourcesNotYetActivated(PathBuf);

/// Refuses unless `<data>/rules` holds no `*.toml` entry and
/// `<worktree>/.oclank/config.toml` is absent, neither looked up through a
/// final symbolic link.
pub(crate) fn refuse_unactivated(
    data: &Path,
    worktree: &Path,
) -> Result<(), SourcesNotYetActivated> {
    holds_no_rules(&data.join(RULES))?;
    is_absent(&worktree.join(".oclank").join("config.toml"))
}

/// A rules namespace that is absent, or a real directory with no entry
/// named like a rules file. Anything else might hold rules.
fn holds_no_rules(rules: &Path) -> Result<(), SourcesNotYetActivated> {
    let refused = || SourcesNotYetActivated(rules.to_path_buf());
    match fs::symlink_metadata(rules) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => parent_is_directory(rules),
        Ok(metadata) if metadata.is_dir() => {
            for entry in fs::read_dir(rules).map_err(|_| refused())? {
                let name = entry.map_err(|_| refused())?.file_name();
                if is_rules_name(name.as_encoded_bytes()) {
                    return Err(refused());
                }
            }
            Ok(())
        }
        Ok(_) | Err(_) => Err(refused()),
    }
}

/// Whether an entry is named as a rules file is, in any case.
fn is_rules_name(name: &[u8]) -> bool {
    name.len() >= b".toml".len()
        && name[name.len() - b".toml".len()..].eq_ignore_ascii_case(b".toml")
}

/// An entry that does not exist in any form, a dangling link included.
fn is_absent(path: &Path) -> Result<(), SourcesNotYetActivated> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => parent_is_directory(path),
        Ok(_) | Err(_) => Err(SourcesNotYetActivated(path.to_path_buf())),
    }
}

/// Whether a not-found `path` is really absent: its nearest existing
/// ancestor must be a directory, and no ancestor on the way may be a
/// dangling link, which would hide an entry rather than lack one.
fn parent_is_directory(path: &Path) -> Result<(), SourcesNotYetActivated> {
    let refused = || SourcesNotYetActivated(path.to_path_buf());
    for ancestor in path.ancestors().skip(1) {
        match fs::metadata(ancestor) {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if fs::symlink_metadata(ancestor).is_ok() {
                    return Err(refused());
                }
            }
            Ok(_) | Err(_) => return Err(refused()),
        }
    }
    Err(refused())
}

#[cfg(test)]
mod tests;
