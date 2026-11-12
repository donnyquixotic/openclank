//! Native spellings retain complete byte values before lending exclusion coordinates.

mod native;

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use oclank_core::permissions::{CommandSpelling, Spelling, SpellingRole};

use super::{PrepareError, PreparedExecutable};

/// Actual recorded and canonical data roots; neither can stand for an unavailable observation.
pub(super) struct DataRoots {
    recorded: PathBuf,
    recorded_normal: PathBuf,
    canonical: PathBuf,
    spellings: [Spelling; 2],
}

impl DataRoots {
    /// Retains supplied absolute roots without resolving the supplied canonical root again.
    pub(super) fn new(recorded: &Path, canonical: &Path) -> Result<Self, PrepareError> {
        let recorded_normal = required(recorded)?;
        let canonical_normal = required(canonical)?;
        if canonical_normal.as_os_str() != canonical.as_os_str() {
            return Err(PrepareError::InvalidPath);
        }
        let spellings = [spelling(&recorded_normal)?, spelling(canonical)?];
        Ok(Self {
            recorded: recorded.to_owned(),
            recorded_normal,
            canonical: canonical.to_owned(),
            spellings,
        })
    }

    /// Recorded and canonical absolute coordinates; native root has zero components.
    pub(super) const fn spellings(&self) -> [&Spelling; 2] {
        [&self.spellings[0], &self.spellings[1]]
    }

    fn values(&self) -> impl Iterator<Item = &[u8]> {
        [&self.recorded, &self.recorded_normal, &self.canonical]
            .map(|path| path.as_os_str().as_bytes())
            .into_iter()
    }
}

struct Qualified {
    path: PathBuf,
    absolute: Spelling,
    relative: Option<Spelling>,
    origin: Origin,
}

enum Origin {
    Lexical,
    Resolved {
        candidate: String,
        presence: native::Presence,
    },
}

impl Qualified {
    fn new(path: PathBuf, worktree: &Path, origin: Origin) -> Result<Self, PrepareError> {
        let absolute = spelling(&path)?;
        let relative = path.strip_prefix(worktree).ok().map(spelling).transpose()?;
        Ok(Self {
            path,
            absolute,
            relative,
            origin,
        })
    }

    fn lend(&self) -> CommandSpelling<'_> {
        CommandSpelling {
            restriction_spelling: self.relative.as_ref().unwrap_or(&self.absolute),
            absolute_spelling: &self.absolute,
        }
    }
}

/// One invocation's qualified paths and native failures, without retaining filesystem objects.
pub(super) struct PreparedPaths {
    spellings: Vec<Qualified>,
    errors: Vec<io::Error>,
    values: Vec<PathBuf>,
}

impl PreparedPaths {
    /// Prepares argument paths once; executable spellings come from the held lookup result.
    pub(super) fn new(
        worktree: &Path,
        executable: &PreparedExecutable,
    ) -> Result<Self, PrepareError> {
        if required(worktree)?.as_os_str() != worktree.as_os_str() {
            return Err(PrepareError::InvalidPath);
        }
        let mut prepared = Self {
            spellings: Vec::new(),
            errors: Vec::new(),
            values: vec![worktree.to_owned()],
        };
        for path in [executable.lookup(), executable.canonical()] {
            prepared.spellings.push(Qualified::new(
                required(Path::new(path))?,
                worktree,
                Origin::Lexical,
            )?);
        }
        for candidate in executable
            .argv()
            .iter()
            .skip(1)
            .flat_map(|word| path_candidates(word))
        {
            prepared.candidate(worktree, candidate)?;
        }
        Ok(prepared)
    }

    /// Qualified lexical and resolved entries, including the held executable spellings.
    pub(super) fn spellings(&self) -> impl Iterator<Item = CommandSpelling<'_>> {
        self.spellings.iter().map(Qualified::lend)
    }

    /// Any native failure prevents a later rule from allowing this invocation.
    pub(super) const fn unresolvable(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Native errors remain available without converting them to presentation text.
    pub(super) fn errors(&self) -> &[io::Error] {
        &self.errors
    }

    /// Resolved argument facts retain the native existence result for the following floor consumer.
    fn resolved_paths(&self) -> impl Iterator<Item = (&str, &Path, native::Presence)> {
        self.spellings
            .iter()
            .filter_map(|spelling| match &spelling.origin {
                Origin::Lexical => None,
                Origin::Resolved {
                    candidate,
                    presence,
                } => Some((candidate.as_str(), spelling.path.as_path(), *presence)),
            })
    }

    /// Complete values for the same executable used in construction and the session's actual roots.
    pub(super) fn values<'a>(
        &'a self,
        executable: &'a PreparedExecutable,
        data: &'a DataRoots,
    ) -> impl Iterator<Item = &'a [u8]> {
        executable
            .values()
            .chain(
                executable
                    .argv()
                    .iter()
                    .skip(1)
                    .flat_map(|word| path_candidates(word))
                    .map(str::as_bytes),
            )
            .chain(self.values.iter().map(|path| path.as_os_str().as_bytes()))
            .chain(
                self.spellings
                    .iter()
                    .map(|spelling| spelling.path.as_os_str().as_bytes()),
            )
            .chain(data.values())
    }

    fn candidate(&mut self, worktree: &Path, candidate: &str) -> Result<(), PrepareError> {
        let joined = worktree.join(candidate);
        let initial = if candidate.contains('/') || candidate.starts_with('.') {
            None
        } else {
            match fs::symlink_metadata(&joined) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.values.push(joined);
                    return Ok(());
                }
                observation => Some(observation),
            }
        };
        let lexical = Qualified::new(native::lexical(&joined)?, worktree, Origin::Lexical)?;
        self.values.push(joined);
        self.spellings.push(lexical);
        match native::resolve(worktree, Path::new(candidate), initial, &mut self.values) {
            Ok(resolved) => self.spellings.push(Qualified::new(
                resolved.path,
                worktree,
                Origin::Resolved {
                    candidate: candidate.to_owned(),
                    presence: resolved.presence,
                },
            )?),
            Err(error) => self.errors.push(error),
        }
        Ok(())
    }
}

/// The three independent nonempty path substrings; no program-option grammar applies.
fn path_candidates(word: &str) -> impl Iterator<Item = &str> {
    let after_second = word.char_indices().nth(2).map(|(index, _)| &word[index..]);
    [
        Some(word),
        word.split_once('=').map(|(_, value)| value),
        after_second,
    ]
    .into_iter()
    .flatten()
    .filter(|candidate| !candidate.is_empty())
}

fn required(path: &Path) -> Result<PathBuf, PrepareError> {
    if !path.is_absolute() || path.as_os_str().as_bytes().contains(&0) {
        return Err(PrepareError::InvalidPath);
    }
    Ok(native::lexical(path)?)
}

fn spelling(path: &Path) -> Result<Spelling, PrepareError> {
    let components = path
        .components()
        .filter(|component| !matches!(component, Component::RootDir))
        .map(|component| component.as_os_str().as_bytes().to_vec())
        .collect();
    Spelling::new(components, SpellingRole::Traversed).ok_or(PrepareError::InvalidPath)
}

#[cfg(test)]
mod tests;
