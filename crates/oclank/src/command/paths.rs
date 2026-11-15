//! Native spellings retain complete byte values before lending exclusion coordinates.

pub(super) mod floor;
pub(super) mod native;

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use oclank_core::permissions::{CommandSpelling, Spelling, SpellingRole};

use super::{PrepareError, PreparedExecutable};

/// Actual recorded and canonical data roots; neither can stand for an unavailable observation.
pub(crate) struct DataRoots {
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

    pub(super) fn values(&self) -> impl Iterator<Item = &[u8]> {
        [&self.recorded, &self.recorded_normal, &self.canonical]
            .map(|path| path.as_os_str().as_bytes())
            .into_iter()
    }
}

/// One normalized absolute path and its coordinates for the secret screen.
pub(super) struct Qualified {
    path: PathBuf,
    absolute: Spelling,
    relative: Option<Spelling>,
}

impl Qualified {
    pub(super) fn new(path: PathBuf, worktree: &Path) -> Result<Self, PrepareError> {
        let absolute = spelling(&path)?;
        let relative = path.strip_prefix(worktree).ok().map(spelling).transpose()?;
        Ok(Self {
            path,
            absolute,
            relative,
        })
    }

    fn lend(&self) -> CommandSpelling<'_> {
        CommandSpelling {
            in_worktree: self.relative.is_some(),
            restriction_spelling: self.relative.as_ref().unwrap_or(&self.absolute),
            absolute_spelling: &self.absolute,
        }
    }
}

struct ResolvedQualified {
    spelling: Qualified,
    presence: native::Presence,
}

enum Input {
    Empty,
    BareMissing(Qualified),
    Qualified {
        lexical: Qualified,
        resolved: Result<ResolvedQualified, io::Error>,
    },
}

struct Entry {
    text: String,
    argument: bool,
    input: Input,
}

/// Exact-input results shared by screening and floor comparisons within one invocation.
pub(super) struct PreparedInputs {
    worktree: PathBuf,
    entries: Vec<Entry>,
    values: Vec<PathBuf>,
    executable: [Qualified; 2],
}

impl PreparedInputs {
    /// Prepares argument inputs once, retaining executable spellings from the held lookup.
    pub(super) fn new(
        worktree: &Path,
        executable: &PreparedExecutable,
    ) -> Result<Self, PrepareError> {
        Self::new_with(worktree, executable, &mut |_| {})
    }

    /// Observes each new exact input, rather than each native syscall.
    pub(super) fn new_with(
        worktree: &Path,
        executable: &PreparedExecutable,
        observed: &mut impl FnMut(&str),
    ) -> Result<Self, PrepareError> {
        let mut prepared = Self::empty(worktree, executable)?;
        for word in &executable.argv()[1..] {
            prepared.prepare(word, true, observed)?;
            for candidate in path_candidates(word) {
                prepared.prepare(candidate, true, observed)?;
            }
            // Empty option values are data facts, independent of deny-path extraction.
            if word.ends_with('=') {
                prepared.prepare("", true, observed)?;
            }
        }
        Ok(prepared)
    }

    fn empty(worktree: &Path, executable: &PreparedExecutable) -> Result<Self, PrepareError> {
        if required(worktree)?.as_os_str() != worktree.as_os_str() {
            return Err(PrepareError::InvalidPath);
        }
        Ok(Self {
            worktree: worktree.to_owned(),
            entries: Vec::new(),
            values: Vec::new(),
            executable: [
                Qualified::new(required(Path::new(executable.lookup()))?, worktree)?,
                Qualified::new(required(Path::new(executable.canonical()))?, worktree)?,
            ],
        })
    }

    pub(super) fn worktree(&self) -> &Path {
        &self.worktree
    }

    /// Reuses an exact input, or observes it once before native preparation.
    pub(super) fn prepare(
        &mut self,
        text: &str,
        argument: bool,
        observed: &mut impl FnMut(&str),
    ) -> Result<(), PrepareError> {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.text == text) {
            entry.argument |= argument;
            return Ok(());
        }
        observed(text);
        let input = if text.is_empty() {
            Input::Empty
        } else {
            self.candidate(text)?
        };
        self.entries.push(Entry {
            text: text.to_owned(),
            argument,
            input,
        });
        Ok(())
    }

    /// Qualified lexical and resolved entries, including the held executable spellings.
    pub(super) fn spellings(&self) -> impl Iterator<Item = CommandSpelling<'_>> {
        self.executable.iter().map(Qualified::lend).chain(
            self.entries
                .iter()
                .filter(|entry| entry.argument)
                .flat_map(|entry| match &entry.input {
                    Input::Empty | Input::BareMissing(_) => [None, None],
                    Input::Qualified { lexical, resolved } => [
                        Some(lexical),
                        resolved.as_ref().ok().map(|result| &result.spelling),
                    ],
                })
                .flatten()
                .map(Qualified::lend),
        )
    }

    /// Lends per-value classifications from held metadata without observing any path again.
    pub(in crate::command) fn argument_facts<'a>(
        &'a self,
        git: &'a floor::GitLocations,
    ) -> impl Iterator<Item = oclank_core::permissions::CommandArgumentFact<'a>> + 'a {
        use oclank_core::permissions::{CommandArgumentFact, CommandArgumentKind, CommandPath};
        self.entries
            .iter()
            .filter(|entry| entry.argument)
            .map(move |entry| {
                let pair = |lexical: &'a Qualified, resolved: &'a Qualified| CommandPath {
                    spellings: [lexical.lend(), resolved.lend()],
                    worktree: lexical
                        .relative
                        .as_ref()
                        .zip(resolved.relative.as_ref())
                        .map(|(left, right)| [left, right]),
                    outside_git: self.disjoint_from_git(&entry.text, git),
                };
                let kind = match &entry.input {
                    Input::Empty => CommandArgumentKind::Empty,
                    Input::BareMissing(path) => CommandArgumentKind::BareMissing(pair(path, path)),
                    Input::Qualified {
                        lexical,
                        resolved: Ok(resolved),
                    } => CommandArgumentKind::Path(pair(lexical, &resolved.spelling)),
                    Input::Qualified {
                        resolved: Err(_), ..
                    } => CommandArgumentKind::Unavailable,
                };
                CommandArgumentFact {
                    value: &entry.text,
                    kind,
                }
            })
    }

    /// Any native argument failure prevents a later rule from allowing this invocation.
    pub(super) fn unresolvable(&self) -> bool {
        self.errors().next().is_some()
    }

    /// Borrows retained native argument errors without converting them to presentation text.
    pub(super) fn errors(&self) -> impl Iterator<Item = &io::Error> {
        self.entries.iter().filter_map(|entry| match &entry.input {
            Input::Qualified {
                resolved: Err(error),
                ..
            } if entry.argument => Some(error),
            Input::Empty | Input::BareMissing(_) | Input::Qualified { .. } => None,
        })
    }

    /// Resolved argument facts retain the native existence result for the floor consumer.
    pub(super) fn resolved_paths(&self) -> impl Iterator<Item = (&str, &Path, native::Presence)> {
        self.entries
            .iter()
            .filter(|entry| entry.argument)
            .filter_map(|entry| match &entry.input {
                Input::Qualified {
                    resolved: Ok(result),
                    ..
                } => Some((
                    entry.text.as_str(),
                    result.spelling.path.as_path(),
                    result.presence,
                )),
                Input::Empty
                | Input::BareMissing(_)
                | Input::Qualified {
                    resolved: Err(_), ..
                } => None,
            })
    }

    /// Complete input and traversal bytes, including locations omitted from argument spellings.
    pub(super) fn values(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.worktree.as_os_str().as_bytes())
            .chain(self.entries.iter().map(|entry| entry.text.as_bytes()))
            .chain(self.values.iter().map(|path| path.as_os_str().as_bytes()))
            .chain(
                self.executable
                    .iter()
                    .map(|path| path.path.as_os_str().as_bytes()),
            )
            .chain(
                self.entries
                    .iter()
                    .flat_map(|entry| match &entry.input {
                        Input::Empty => [None, None],
                        Input::BareMissing(path) => [Some(&path.path), None],
                        Input::Qualified { lexical, resolved } => [
                            Some(&lexical.path),
                            resolved.as_ref().ok().map(|result| &result.spelling.path),
                        ],
                    })
                    .flatten()
                    .map(|path| path.as_os_str().as_bytes()),
            )
    }

    fn candidate(&mut self, candidate: &str) -> Result<Input, PrepareError> {
        let joined = self.worktree.join(candidate);
        let initial = if candidate.contains('/') || candidate.starts_with('.') {
            None
        } else {
            match fs::symlink_metadata(&joined) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Input::BareMissing(Qualified::new(joined, &self.worktree)?));
                }
                observation => Some(observation),
            }
        };
        let lexical = Qualified::new(native::lexical(&joined)?, &self.worktree)?;
        self.values.push(joined);
        let resolved = match native::resolve(
            &self.worktree,
            Path::new(candidate),
            initial,
            &mut self.values,
        ) {
            Ok(result) => Ok(ResolvedQualified {
                spelling: Qualified::new(result.path, &self.worktree)?,
                presence: result.presence,
            }),
            Err(error) => Err(error),
        };
        Ok(Input::Qualified { lexical, resolved })
    }
}

/// The three independent nonempty path substrings; no program-option grammar applies.
pub(super) fn path_candidates(word: &str) -> impl Iterator<Item = &str> {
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

/// A redirection is one exact path, without the option suffixes extracted from argv words.
pub(in crate::command) fn script_path(
    worktree: &Path,
    value: &str,
    data: &DataRoots,
) -> Result<oclank_core::tools::command::ScriptPathFacts, PrepareError> {
    use oclank_core::tools::command::ScriptPathFacts;

    let joined = worktree.join(value);
    let lexical = native::lexical(&joined)?;
    let mut values = vec![PathBuf::from(value), joined, lexical.clone()];
    let resolved = match native::resolve(worktree, Path::new(value), None, &mut values) {
        Ok(result) => Ok(spelling(&result.path)?),
        Err(error) => Err(error.kind()),
    };
    Ok(ScriptPathFacts {
        lexical: spelling(&lexical)?,
        resolved,
        worktree: spelling(worktree)?,
        data_roots: data.spellings.clone(),
        values: values
            .iter()
            .map(|path| path.as_os_str().as_bytes().to_vec())
            .chain(data.values().map(<[u8]>::to_vec))
            .collect(),
    })
}

#[cfg(test)]
mod tests;
