//! Floor predicates compare only the original inputs and locations selected by the live binding.

use std::io;
use std::path::Path;

use oclank_core::permissions::{OutputForm, RootTargets, floor_output};

use super::native::Presence;
use super::{Entry, Input, PreparedInputs};
use crate::command::PrepareError;
use crate::repository::Binding;

/// Only the current binding can establish that no Git locations apply.
pub(in crate::command) enum GitLocations {
    NoGit,
    Unavailable,
    Repository(Vec<String>),
}

impl GitLocations {
    /// Retains native observations of the private, common and worktree Git locations.
    pub(in crate::command) fn prepare(
        binding: &Binding,
        inputs: &mut PreparedInputs,
        observed: &mut impl FnMut(&str),
    ) -> Result<Self, PrepareError> {
        let (worktree, git) = match binding {
            Binding::Plain(_) => return Ok(Self::NoGit),
            Binding::Unbound(_) => return Err(PrepareError::UnboundScope),
            Binding::Repository { worktree, git, .. } => (worktree, git),
        };
        let marker = Path::new(worktree).join(".git");
        let marker = marker.to_str().ok_or(PrepareError::InvalidUtf8)?;
        let mut roots = Vec::new();
        let mut valid = true;
        for text in [git.git_dir(), git.common_dir(), marker] {
            valid &= Path::new(text).is_absolute();
            inputs.prepare(text, false, observed)?;
            if !roots.iter().any(|root| root == text) {
                roots.push(text.to_owned());
            }
        }
        Ok(if valid {
            Self::Repository(roots)
        } else {
            Self::Unavailable
        })
    }
}

impl PreparedInputs {
    /// Aggregates only original words, including lexical roots and unavailable native results.
    pub(in crate::command) fn root_targets(&self, words: &[String]) -> RootTargets {
        if words.iter().any(|word| self.root_target(word)) {
            RootTargets::RootOrUnavailable
        } else {
            RootTargets::NoRoot
        }
    }

    /// Lends the exact parsed destination when its coordinates avoid every bound Git root.
    pub(in crate::command) fn output_outside_git<'a>(
        &self,
        words: &'a [String],
        git: &GitLocations,
    ) -> Option<&'a str> {
        match floor_output(words) {
            OutputForm::Path(path) if self.outside_git(path, git) => Some(path),
            OutputForm::NoOutput | OutputForm::Unsupported | OutputForm::Path(_) => None,
        }
    }

    fn entry(&self, text: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.text == text)
    }

    fn root_target(&self, word: &str) -> bool {
        let Some(entry) = self.entry(word) else {
            return true;
        };
        match &entry.input {
            Input::Empty => self.worktree == Path::new("/"),
            Input::BareMissing(path) => path.path == Path::new("/"),
            Input::Qualified { lexical, resolved } => {
                lexical.path == Path::new("/")
                    || match resolved {
                        Ok(result) => {
                            result.presence == Presence::Existing
                                && result.spelling.path == Path::new("/")
                        }
                        Err(error) => error.kind() != io::ErrorKind::NotFound,
                    }
            }
        }
    }

    fn outside_git(&self, text: &str, git: &GitLocations) -> bool {
        self.avoids_git(text, git, |path, root| path.starts_with(root))
    }

    /// Allow paths must neither contain nor lie within any held lexical/resolved Git location.
    pub(super) fn disjoint_from_git(&self, text: &str, git: &GitLocations) -> bool {
        self.avoids_git(text, git, |path, root| {
            path.starts_with(root) || root.starts_with(path)
        })
    }

    fn avoids_git(
        &self,
        text: &str,
        git: &GitLocations,
        overlaps: impl Fn(&Path, &Path) -> bool,
    ) -> bool {
        let Some((lexical, resolved)) = self.entry(text).and_then(|entry| self.destination(entry))
        else {
            return false;
        };
        match git {
            GitLocations::NoGit => true,
            GitLocations::Unavailable => false,
            GitLocations::Repository(roots) => roots.iter().all(|root| {
                let Some(entry) = self.entry(root) else {
                    return false;
                };
                match &entry.input {
                    Input::Qualified {
                        lexical: root_lexical,
                        resolved: Ok(root_resolved),
                    } if root_resolved.presence == Presence::Existing => {
                        let locations = [&root_lexical.path, &root_resolved.spelling.path];
                        !locations
                            .iter()
                            .any(|root| overlaps(lexical, root) || overlaps(resolved, root))
                    }
                    Input::Empty | Input::BareMissing(_) | Input::Qualified { .. } => false,
                }
            }),
        }
    }

    fn destination<'a>(&'a self, entry: &'a Entry) -> Option<(&'a Path, &'a Path)> {
        match &entry.input {
            Input::Empty => Some((&self.worktree, &self.worktree)),
            Input::BareMissing(path) => Some((&path.path, &path.path)),
            Input::Qualified {
                lexical,
                resolved: Ok(result),
            } => Some((&lexical.path, &result.spelling.path)),
            Input::Qualified {
                resolved: Err(_), ..
            } => None,
        }
    }
}

#[cfg(test)]
mod tests;
