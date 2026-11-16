//! One command owns the executable and native results that screening and the floor borrow.

use std::io;
use std::path::Path;

use oclank_core::permissions::{
    CommandSpelling, FloorHit, FloorPathFacts, OutputForm, floor_denial, floor_output,
};

use super::paths::PreparedInputs;
use super::paths::floor::GitLocations;
use super::{DataRoots, PrepareError, PreparedExecutable, SearchPath};
use crate::repository::Binding;

/// Invocation-bound native preparation, without execution permission or retained native objects.
pub(crate) struct PreparedCommand {
    executable: PreparedExecutable,
    inputs: PreparedInputs,
    git: GitLocations,
}

impl PreparedCommand {
    pub(super) fn prepare(
        search: &SearchPath,
        argv: Vec<String>,
        binding: &Binding,
    ) -> Result<Self, PrepareError> {
        Self::prepare_with(search, argv, binding, |_| {})
    }

    fn prepare_with(
        search: &SearchPath,
        argv: Vec<String>,
        binding: &Binding,
        mut observed: impl FnMut(&str),
    ) -> Result<Self, PrepareError> {
        let worktree = match binding {
            Binding::Plain(worktree) | Binding::Repository { worktree, .. } => worktree,
            Binding::Unbound(_) => return Err(PrepareError::UnboundScope),
        };
        if Path::new(worktree) != search.worktree {
            return Err(PrepareError::ScopeMismatch);
        }
        let executable = search.prepare(argv)?;
        Self::from_executable(&search.worktree, executable, binding, &mut observed)
    }

    fn from_executable(
        worktree: &Path,
        executable: PreparedExecutable,
        binding: &Binding,
        observed: &mut impl FnMut(&str),
    ) -> Result<Self, PrepareError> {
        let mut inputs = PreparedInputs::new_with(worktree, &executable, observed)?;
        if let OutputForm::Path(path) = floor_output(&executable.argv()[1..]) {
            inputs.prepare(path, true, observed)?;
        }
        let git = GitLocations::prepare(binding, &mut inputs, observed)?;
        Ok(Self {
            executable,
            inputs,
            git,
        })
    }

    /// Prepares new words against the same selected executable, without repeating PATH lookup.
    /// `binding` must be the same live binding used for the original preparation.
    ///
    /// # Errors
    /// Refuses changed command names, invalid words or native argument preparation failures.
    pub(crate) fn with_arguments(
        &self,
        argv: Vec<String>,
        binding: &Binding,
    ) -> Result<Self, PrepareError> {
        super::validate(&argv)?;
        if argv[0] != self.executable.argv()[0] {
            return Err(PrepareError::InvalidArguments);
        }
        let worktree = match binding {
            Binding::Plain(worktree) | Binding::Repository { worktree, .. } => worktree,
            Binding::Unbound(_) => return Err(PrepareError::UnboundScope),
        };
        if Path::new(worktree) != self.worktree() {
            return Err(PrepareError::ScopeMismatch);
        }
        let executable = PreparedExecutable {
            argv,
            lookup: self.executable.lookup().to_owned(),
            canonical: self.executable.canonical().to_owned(),
            in_worktree: self.executable.in_worktree(),
        };
        Self::from_executable(self.worktree(), executable, binding, &mut |_| {})
    }

    /// The unchanged argument vector and its selected executable spellings.
    pub(crate) const fn executable(&self) -> &PreparedExecutable {
        &self.executable
    }

    /// The fixed canonical worktree used for all relative native preparation.
    pub(crate) fn worktree(&self) -> &Path {
        self.inputs.worktree()
    }

    /// Pure facts for this owner's original tail words and actual bound Git locations.
    pub(crate) fn floor_facts(&self) -> FloorPathFacts<'_> {
        FloorPathFacts {
            root_targets: self.inputs.root_targets(&self.executable.argv()[1..]),
            output_outside_git: self.output_outside_git(),
        }
    }

    fn output_outside_git(&self) -> Option<&str> {
        self.inputs
            .output_outside_git(&self.executable.argv()[1..], &self.git)
    }

    /// Per-value native classifications retain the same bound Git evidence as the floor.
    pub(super) fn argument_facts(
        &self,
    ) -> impl Iterator<Item = oclank_core::permissions::CommandArgumentFact<'_>> {
        self.inputs.argument_facts(&self.git)
    }

    /// Resolved argument names and native presence, without repeating their preparation.
    pub(super) fn resolved_paths(
        &self,
    ) -> impl Iterator<Item = (&str, &Path, super::paths::native::Presence)> {
        self.inputs.resolved_paths()
    }

    /// The first code-owned floor hit, with names and facts from this same invocation.
    pub(crate) fn floor_denial(&self) -> Option<FloorHit> {
        floor_denial(
            self.executable.names(),
            &self.executable.argv()[1..],
            self.floor_facts(),
        )
    }

    /// Held executable and qualified argument spellings; bound Git locations are not arguments.
    pub(crate) fn spellings(&self) -> impl Iterator<Item = CommandSpelling<'_>> {
        self.inputs.spellings()
    }

    /// A failed argument resolution keeps a later rule from allowing this call.
    pub(crate) fn unresolvable(&self) -> bool {
        self.inputs.unresolvable()
    }

    /// Native argument failures retain their original error kinds and sources.
    pub(crate) fn errors(&self) -> impl Iterator<Item = &io::Error> {
        self.inputs.errors()
    }

    /// Original and complete derived values before any exclusion result or display escaping.
    pub(crate) fn values<'a>(&'a self, data: &'a DataRoots) -> impl Iterator<Item = &'a [u8]> {
        self.executable
            .values()
            .chain(self.inputs.values())
            .chain(data.values())
    }
}

#[cfg(test)]
mod tests;
