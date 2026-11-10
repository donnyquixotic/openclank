//! Resolving a requested path through the links it names, from the held
//! worktree one component at a time. A link's text is read from the link
//! itself and replaces it in the pending components; `..` returns to the
//! parent actually reached, never a lexical one; a link that would leave
//! the worktree, a loop, or more than 40 links refuse. The tools then
//! select the expanded components with their usual no-follow walk, so a
//! link swapped after resolution is a change, not a redirection.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Component, Path};

use oclank_core::permissions::{matches_builtin_secret_component, matches_builtin_secret_pair};
use oclank_core::tools::{ReadFailure, Stop, Stopped};

use super::{RepositoryReads, context_failure, is_not_found_context};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::symlink::SymlinkMetadataError;

/// The most links one resolution follows, as Linux bounds its own.
const MAX_LINKS: usize = 40;

/// What the model is told of a link whose resolution leaves the worktree.
pub(super) const LEAVES: &str = "The path leads outside the repository worktree through a link.";

/// What the model is told of a resolution past the bound, a loop included.
pub(super) const TOO_MANY: &str = "The path passes through too many links.";

/// A requested path resolved through its links.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Resolved {
    /// The components a no-follow walk from the worktree selects; beyond
    /// the first missing one, the missing suffix.
    pub(super) expanded: Vec<String>,
    /// Every spelling the request is known by, for its restrictions: the
    /// requested one, each expansion a link made, normalized lexically, and
    /// the final expanded and canonical ones.
    pub(super) spellings: Vec<Vec<String>>,
    pub(super) followed: bool,
}

impl Resolved {
    /// The expanded components, borrowed.
    pub(super) fn names(&self) -> Vec<&str> {
        self.expanded.iter().map(String::as_str).collect()
    }

    /// The expanded components joined, the spelling records store.
    pub(super) fn stored(&self) -> String {
        self.expanded.join("/")
    }

    /// The line a result adds when a link was followed.
    pub(super) fn note(&self) -> Option<String> {
        self.followed
            .then(|| format!("Resolved {} through a link.", self.stored()))
    }
}

/// The other spellings a resolved path is known by through links. Each
/// is aligned with the expanded one on the components they share at their
/// end, for the entries beneath a resolved directory, and every spelling's
/// every prefix is kept, for the guidance and ignore files along the way.
#[derive(Debug, Default)]
pub(super) struct Aliases {
    beneath: Vec<(Vec<String>, Vec<String>)>,
    /// Every other spelling once, whose prefixes are checked in place.
    spellings: Vec<Vec<String>>,
}

impl Resolved {
    /// The other spellings of the resolved path.
    pub(super) fn aliases(&self) -> Aliases {
        let expanded = &self.expanded;
        let others = || {
            self.spellings
                .iter()
                .filter(|spelling| **spelling != *expanded)
        };
        Aliases {
            beneath: others()
                .map(|spelling| {
                    let shared = spelling
                        .iter()
                        .rev()
                        .zip(expanded.iter().rev())
                        .take_while(|(left, right)| left == right)
                        .count();
                    (
                        expanded[..expanded.len() - shared].to_vec(),
                        spelling[..spelling.len() - shared].to_vec(),
                    )
                })
                .collect(),
            spellings: others().cloned().collect(),
        }
    }
}

/// How a resolution ended.
pub(super) enum Resolution {
    Resolved(Resolved),
    /// A directory on the way is excluded by its name or identity.
    Excluded,
}

impl RepositoryReads {
    /// Resolves the requested components `requested` through every link
    /// they name; the last component is left for the tool to select, unless
    /// it is itself a link.
    pub(super) fn resolve(
        &self,
        requested: &[&str],
        stop: &Stop,
    ) -> Result<Resolution, ReadFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let root = self
            .reach
            .context
            .directory(deadline, cancel)
            .map_err(context_failure)?;
        let canonical_root = root.native().canonical_path().to_owned();
        let mut walk = Walk {
            chain: vec![root],
            expanded: Vec::new(),
            pending: requested.iter().map(|name| (*name).to_owned()).collect(),
            spellings: lexical(
                requested
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>()
                    .iter(),
            )
            .into_iter()
            .collect(),
            followed: 0,
        };
        while let Some(name) = walk.pending.pop_front() {
            if !walk.step(self, name, &canonical_root, stop)? {
                return Ok(Resolution::Excluded);
            }
        }
        let canonical = walk.canonical(&canonical_root);
        let Walk {
            expanded,
            mut spellings,
            followed,
            ..
        } = walk;
        spellings.push(expanded.clone());
        if canonical != expanded {
            spellings.push(canonical);
        }
        Ok(Resolution::Resolved(Resolved {
            expanded,
            spellings,
            followed: followed > 0,
        }))
    }
}

impl RepositoryReads {
    /// `requested` resolved through its links, or `None` when any of its
    /// spellings is excluded.
    pub(super) fn resolved(
        &self,
        requested: &str,
        stop: &Stop,
    ) -> Result<Option<Resolved>, ReadFailure> {
        self.resolved_names(&self.walked(requested)?, stop)
    }

    /// Whether the entry at `path`, its expanded components from the root,
    /// is excluded under a spelling `aliases` knows a directory above it by.
    pub(super) fn excluded_beneath(&self, aliases: &Aliases, path: &[&str]) -> bool {
        aliases.beneath.iter().any(|(covered, spelling)| {
            let Some(suffix) =
                path.strip_prefix(&covered.iter().map(String::as_str).collect::<Vec<_>>()[..])
            else {
                return false;
            };
            let full: Vec<&str> = spelling
                .iter()
                .map(String::as_str)
                .chain(suffix.iter().copied())
                .collect();
            self.excluded(&full) || builtin_excluded(&full)
        })
    }

    /// Whether a file named `name` in any directory the path was known by
    /// on the way, under any spelling, is excluded. Which directory each
    /// spelling's prefix names is not tracked, so a match drops a guidance
    /// or ignore file that may belong to another directory, never the
    /// other way round.
    pub(super) fn excluded_along(&self, aliases: &Aliases, name: &str) -> bool {
        aliases.spellings.iter().any(|spelling| {
            (0..=spelling.len()).any(|end| {
                let full: Vec<&str> = spelling[..end]
                    .iter()
                    .map(String::as_str)
                    .chain(std::iter::once(name))
                    .collect();
                self.excluded(&full) || builtin_excluded(&full)
            })
        })
    }

    /// The components of `requested` as resolution walks them: `..` kept
    /// to be resolved physically, refused only when it climbs above the
    /// worktree.
    pub(super) fn walked<'a>(&self, requested: &'a str) -> Result<Vec<&'a str>, ReadFailure> {
        super::super::request::walked_components(requested, &self.worktree)
            .map_err(|error| ReadFailure::Failed(error.to_string()))
    }

    /// The components `names` resolved through their links, or `None`
    /// when any of their spellings is excluded.
    pub(super) fn resolved_names(
        &self,
        names: &[&str],
        stop: &Stop,
    ) -> Result<Option<Resolved>, ReadFailure> {
        let Resolution::Resolved(resolved) = self.resolve(names, stop)? else {
            return Ok(None);
        };
        let excluded = resolved.spellings.iter().any(|spelling| {
            let names: Vec<&str> = spelling.iter().map(String::as_str).collect();
            self.excluded(&names) || builtin_excluded(&names)
        });
        Ok((!excluded).then_some(resolved))
    }
}

/// Whether a built-in secret name or pair of names occurs in `names`.
fn builtin_excluded(names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| matches_builtin_secret_component(name.as_bytes()))
        || names
            .windows(2)
            .any(|pair| matches_builtin_secret_pair(pair[0].as_bytes(), pair[1].as_bytes()))
}

/// A resolution in progress: the directories reached from the root, the
/// components they were reached by, and what is left to resolve.
struct Walk<'r> {
    /// Always one longer than the components walked through directories.
    chain: Vec<ContextDirectory<'r>>,
    expanded: Vec<String>,
    pending: VecDeque<String>,
    spellings: Vec<Vec<String>>,
    followed: usize,
}

impl Walk<'_> {
    /// Resolves one component; `false` when it reached an excluded
    /// directory.
    fn step(
        &mut self,
        reads: &RepositoryReads,
        name: String,
        canonical_root: &Path,
        stop: &Stop,
    ) -> Result<bool, ReadFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        match name.as_str() {
            "." => return Ok(true),
            ".." => {
                if self.chain.len() < 2 {
                    return Err(refused(LEAVES));
                }
                self.chain.pop();
                self.expanded.pop();
                return Ok(true);
            }
            _ => {}
        }
        let Some(held) = self.chain.last() else {
            return Err(refused(LEAVES));
        };
        if let Some(text) = held
            .link_text(OsStr::new(&name), deadline, cancel)
            .map_err(link_failure)?
        {
            self.follow(&text, &reads.worktree, canonical_root)?;
            return Ok(true);
        }
        if self.pending.is_empty() {
            self.expanded.push(name);
            return Ok(true);
        }
        match held.select_directory(OsStr::new(&name), deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(directory)) => {
                self.chain.push(directory);
                self.expanded.push(name);
                Ok(true)
            }
            Ok(DirectoryContext::Excluded) => Ok(false),
            Err(error) if is_not_found_context(&error) => {
                self.expanded.push(name);
                self.missing_suffix()?;
                Ok(true)
            }
            Err(error) => Err(context_failure(error)),
        }
    }

    /// Replaces a link by its `text`, which is relative to the link's
    /// directory, or absolute beneath the worktree's recorded or canonical
    /// path.
    fn follow(
        &mut self,
        text: &OsStr,
        worktree: &str,
        canonical_root: &Path,
    ) -> Result<(), ReadFailure> {
        self.followed += 1;
        if self.followed > MAX_LINKS {
            return Err(refused(TOO_MANY));
        }
        let text = text
            .to_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(|| refused("The path passes through a link whose text cannot be used."))?;
        let path = Path::new(text);
        let relative = if path.is_absolute() {
            let beneath = path
                .strip_prefix(worktree)
                .or_else(|_| path.strip_prefix(canonical_root))
                .map_err(|_| refused(LEAVES))?;
            self.expanded.clear();
            self.chain.truncate(1);
            beneath
        } else {
            path
        };
        let mut components = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(name) => components.push(name.to_string_lossy().into_owned()),
                Component::CurDir => components.push(".".to_owned()),
                Component::ParentDir => components.push("..".to_owned()),
                Component::RootDir | Component::Prefix(_) => return Err(refused(LEAVES)),
            }
        }
        for component in components.into_iter().rev() {
            self.pending.push_front(component);
        }
        if let Some(spelling) = lexical(self.expanded.iter().chain(&self.pending)) {
            self.spellings.push(spelling);
        }
        Ok(())
    }

    /// Takes what is pending beyond a missing directory as the missing
    /// suffix, which cannot climb back out of the missing directory.
    fn missing_suffix(&mut self) -> Result<(), ReadFailure> {
        for name in self.pending.drain(..) {
            match name.as_str() {
                "." => {}
                ".." => {
                    return Err(refused(
                        "The path climbs out of a directory that does not exist.",
                    ));
                }
                _ => self.expanded.push(name),
            }
        }
        Ok(())
    }

    /// The canonical spelling: the deepest directory reached, by its
    /// canonical name beneath the worktree's, then the components beyond it.
    fn canonical(&self, canonical_root: &Path) -> Vec<String> {
        let reached = self.chain.len() - 1;
        let held = self.chain.last().and_then(|held| {
            held.native()
                .canonical_path()
                .strip_prefix(canonical_root)
                .ok()
        });
        let Some(held) = held else {
            return self.expanded.clone();
        };
        held.components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .chain(self.expanded.iter().skip(reached).cloned())
            .collect()
    }
}

/// `names` with `.` dropped and `..` removing the name before it; `None`
/// when it climbs past the worktree.
fn lexical<'a>(names: impl Iterator<Item = &'a String>) -> Option<Vec<String>> {
    let mut normal = Vec::new();
    for name in names {
        match name.as_str() {
            "." => {}
            ".." => {
                normal.pop()?;
            }
            _ => normal.push(name.clone()),
        }
    }
    Some(normal)
}

pub(super) fn link_failure(error: SymlinkMetadataError) -> ReadFailure {
    match error {
        SymlinkMetadataError::Cancelled => Stopped::Cancelled.into(),
        SymlinkMetadataError::TimedOut => Stopped::TimedOut.into(),
        SymlinkMetadataError::Io(kind) => std::io::Error::from(kind).into(),
        SymlinkMetadataError::Changed | SymlinkMetadataError::WrongKind => super::changed(),
        SymlinkMetadataError::TooLong
        | SymlinkMetadataError::InvalidTarget
        | SymlinkMetadataError::Storage => {
            refused("The path passes through a link whose text cannot be used.")
        }
    }
}

fn refused(message: &str) -> ReadFailure {
    ReadFailure::Failed(message.to_owned())
}

#[cfg(test)]
mod tests;
