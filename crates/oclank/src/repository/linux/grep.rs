//! `grep`: a regular expression matched against each line of the files
//! beneath a path in the worktree, visited depth first in name order under
//! the same rules as `list`, so ignored, excluded, linked and other entries
//! are never searched. Results are bounded; a bounded search says so.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;

use ignore::gitignore::Gitignore;
use oclank_core::tools::{GrepArgs, ReadFailure, Stop};
use regex::{Regex, RegexBuilder};

use super::guidance::Observed;
use super::list::Entry;
use super::{
    EXCLUDED, Located, RepositoryReads, content_failure, context_failure, is_not_found_context,
    missing, selection_failure,
};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};

/// The most matching lines one search shows.
pub(super) const MAX_MATCHES: usize = 200;

/// The most bytes one search shows, its closing note included.
const MAX_MATCH_BYTES: usize = 32 * 1024;

/// The bytes kept for the closing note, which states every count it can.
const NOTE_RESERVE: usize = 256;

/// The most files one search reads.
const MAX_FILES: usize = 20_000;

/// The largest file one search reads; a larger one is skipped.
const MAX_FILE_BYTES: usize = 1024 * 1024;

/// The longest matching line shown, in characters.
const MAX_LINE_CHARS: usize = 500;

/// The most memory the compiled pattern may take.
const MAX_PATTERN_BYTES: usize = 1024 * 1024;

/// One search in progress.
struct Search<'a> {
    reads: &'a RepositoryReads,
    pattern: Regex,
    stop: &'a Stop,
    shown: String,
    matches: usize,
    files: usize,
    /// Set once a bound stopped the search.
    bounded: bool,
    /// Files too large or not text.
    skipped: usize,
    excluded: usize,
}

impl RepositoryReads {
    pub(super) fn grep(&self, args: &GrepArgs, stop: &Stop) -> Result<String, ReadFailure> {
        let pattern = RegexBuilder::new(args.pattern())
            .case_insensitive(args.ignore_case())
            .size_limit(MAX_PATTERN_BYTES)
            .build()
            .map_err(|error| ReadFailure::Failed(format!("The pattern is not valid: {error}")))?;
        let names = self.names(args.path())?;
        if self.excluded(&names) {
            return Err(ReadFailure::Failed(EXCLUDED.to_owned()));
        }
        let mut search = Search {
            reads: self,
            pattern,
            stop,
            shown: String::new(),
            matches: 0,
            files: 0,
            bounded: false,
            skipped: 0,
            excluded: 0,
        };
        let observed = RefCell::new(Vec::new());
        let rules = RefCell::new(Vec::new());
        let visit = |directory: &ContextDirectory<'_>, scope: &[&str]| {
            search_scope(self, directory, scope, &observed, &rules, stop)
        };
        let (parents, last) = match names.split_last() {
            Some((last, parents)) => (parents, Some(*last)),
            None => (&names[..], None),
        };
        let located = self.descend(parents, last.as_slice(), stop, visit, |parent| {
            let Some(last) = last else {
                return search
                    .directory(parent, &mut Vec::new(), &mut rules.borrow_mut())
                    .map(Located::Found);
            };
            search.target(parent, &names, last, &observed, &rules)
        })?;
        match located {
            Located::Found(()) => {
                let guidance = self.turn()?.supply(observed.into_inner())?;
                Ok(guidance + &search.render())
            }
            Located::Missing => Ok(format!("The path {} does not exist.", args.path())),
            Located::Excluded => Err(ReadFailure::Failed(EXCLUDED.to_owned())),
        }
    }
}

/// Adds `directory`'s guidance and ignore rules, at `scope` from the root.
fn search_scope(
    reads: &RepositoryReads,
    directory: &ContextDirectory<'_>,
    scope: &[&str],
    observed: &RefCell<Vec<(String, Observed)>>,
    rules: &RefCell<Vec<Gitignore>>,
    stop: &Stop,
) -> Result<(), ReadFailure> {
    let source = reads.observe_guidance(directory, scope, stop)?;
    observed.borrow_mut().push((scope.join("/"), source));
    rules
        .borrow_mut()
        .push(reads.ignore_rules(directory, scope, stop)?);
    Ok(())
}

impl Search<'_> {
    /// Searches `last`, the final component of `names`, beneath `parent`:
    /// a directory recursively, or a single file.
    fn target(
        &mut self,
        parent: &ContextDirectory<'_>,
        names: &[&str],
        last: &str,
        observed: &RefCell<Vec<(String, Observed)>>,
        rules: &RefCell<Vec<Gitignore>>,
    ) -> Result<Located<()>, ReadFailure> {
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        match parent.select_directory(OsStr::new(last), deadline, cancel) {
            Ok(DirectoryContext::Excluded) => Ok(Located::Excluded),
            Ok(DirectoryContext::NotExcluded(directory)) => {
                search_scope(self.reads, &directory, names, observed, rules, self.stop)?;
                let mut path: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
                self.directory(&directory, &mut path, &mut rules.borrow_mut())?;
                Ok(Located::Found(()))
            }
            Err(error) if is_not_found_context(&error) => missing(parent, &[last], self.stop),
            Err(ContextError::Identity(IdentityError::Io(error)))
                if error.kind() == io::ErrorKind::NotADirectory =>
            {
                match parent.select_regular(OsStr::new(last), deadline, cancel) {
                    Ok(None) => Ok(Located::Excluded),
                    Ok(Some(selected)) => {
                        self.file(&selected, &names.join("/"))?;
                        Ok(Located::Found(()))
                    }
                    Err(error) => Err(selection_failure(error)),
                }
            }
            Err(error) => Err(context_failure(error)),
        }
    }

    /// Searches every kept entry of `directory`, at `path` from the root,
    /// under `rules` from the root down to it.
    fn directory(
        &mut self,
        directory: &ContextDirectory<'_>,
        path: &mut Vec<String>,
        rules: &mut Vec<Gitignore>,
    ) -> Result<(), ReadFailure> {
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        let mut entries = directory
            .entries(deadline, cancel)
            .map_err(context_failure)?
            .entries;
        entries.sort_by(|left, right| left.0.as_encoded_bytes().cmp(right.0.as_encoded_bytes()));
        for (name, kind) in entries {
            if self.bounded {
                return Ok(());
            }
            self.stop.check()?;
            let names: Vec<&str> = path.iter().map(String::as_str).collect();
            match self
                .reads
                .classify(directory, &names, &name, kind, rules, self.stop)?
            {
                Entry::Kept {
                    name,
                    is_dir: false,
                } => self.kept_file(directory, path, &name)?,
                Entry::Kept { name, is_dir: true } => {
                    self.kept_directory(directory, path, rules, name)?;
                }
                Entry::Excluded => self.excluded += 1,
                Entry::Ignored | Entry::Other => {}
            }
        }
        Ok(())
    }

    fn kept_file(
        &mut self,
        directory: &ContextDirectory<'_>,
        path: &[String],
        name: &str,
    ) -> Result<(), ReadFailure> {
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        match directory.select_regular(OsStr::new(name), deadline, cancel) {
            Ok(None) => {
                self.excluded += 1;
                Ok(())
            }
            Ok(Some(selected)) => {
                let shown = if path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{}/{name}", path.join("/"))
                };
                self.file(&selected, &shown)
            }
            // A file removed or replaced meanwhile is not searched.
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                // A file that cannot be read safely is skipped and counted,
                // unless the search itself was stopped.
                if let ReadFailure::Stopped(stopped) = selection_failure(error) {
                    return Err(stopped.into());
                }
                self.skipped += 1;
                Ok(())
            }
        }
    }

    fn kept_directory(
        &mut self,
        directory: &ContextDirectory<'_>,
        path: &mut Vec<String>,
        rules: &mut Vec<Gitignore>,
        name: String,
    ) -> Result<(), ReadFailure> {
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        match directory.select_directory(OsStr::new(&name), deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(child)) => {
                path.push(name);
                let scope: Vec<&str> = path.iter().map(String::as_str).collect();
                rules.push(self.reads.ignore_rules(&child, &scope, self.stop)?);
                let searched = self.directory(&child, path, rules);
                rules.pop();
                path.pop();
                searched
            }
            Ok(DirectoryContext::Excluded) => {
                self.excluded += 1;
                Ok(())
            }
            Err(error) if is_not_found_context(&error) => Ok(()),
            Err(error) => Err(context_failure(error)),
        }
    }

    /// Matches each line of `selected`, shown as `shown`, within the bounds.
    fn file(&mut self, selected: &SelectedRegular<'_, '_>, shown: &str) -> Result<(), ReadFailure> {
        self.files += 1;
        if self.files > MAX_FILES {
            self.bounded = true;
            return Ok(());
        }
        let content = match selected.acquire_complete(
            &self.reads.reach.kernel,
            MAX_FILE_BYTES,
            self.stop.deadline(),
            self.stop.cancel(),
        ) {
            Ok(content) => content,
            Err(ContentError::TooLarge) => {
                self.skipped += 1;
                return Ok(());
            }
            Err(error) => return Err(content_failure(error)),
        };
        let Ok(text) = std::str::from_utf8(content.bytes()) else {
            self.skipped += 1;
            return Ok(());
        };
        for (number, line) in (1..).zip(text.lines()) {
            if !self.pattern.is_match(line) {
                continue;
            }
            let line = match line.char_indices().nth(MAX_LINE_CHARS) {
                Some((cut, _)) => format!("{} [line cut]", &line[..cut]),
                None => line.to_owned(),
            };
            let entry = format!("{shown}:{number}: {line}\n");
            if self.matches == MAX_MATCHES
                || self.shown.len() + entry.len() > MAX_MATCH_BYTES - NOTE_RESERVE
            {
                self.bounded = true;
                return Ok(());
            }
            self.shown.push_str(&entry);
            self.matches += 1;
        }
        Ok(())
    }

    /// The matching lines and what the search left out.
    fn render(self) -> String {
        let mut text = if self.shown.is_empty() {
            "No matches.\n".to_owned()
        } else {
            self.shown
        };
        let mut notes = Vec::new();
        if self.bounded {
            notes.push(
                "the search stopped at its bound, so more may match; narrow the pattern or path"
                    .to_owned(),
            );
        }
        if self.skipped > 0 {
            notes.push(format!(
                "{} files skipped as too large or not text",
                self.skipped
            ));
        }
        if self.excluded > 0 {
            notes.push(format!("{} excluded entries not searched", self.excluded));
        }
        if !notes.is_empty() {
            let note = format!("[{}.]\n", notes.join("; "));
            text.push_str(&note);
        }
        text
    }
}

#[cfg(test)]
mod tests;
