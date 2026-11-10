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
use super::resolve::Aliases;
use super::{
    EXCLUDED, Located, RepositoryReads, content_failure, context_failure, is_not_found_context,
    missing, selection_failure,
};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::entries::MAX_ENTRIES;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::regular_file::RegularFileError;

/// The most matching lines one search shows.
pub(super) const MAX_MATCHES: usize = 200;

/// The most bytes one search shows, its closing note included.
const MAX_MATCH_BYTES: usize = 32 * 1024;

/// The bytes kept for the closing note, which states every count it can.
const NOTE_RESERVE: usize = 512;

/// The most files one search reads.
const MAX_FILES: usize = 20_000;

/// The largest file one search reads; a larger one is skipped.
const MAX_FILE_BYTES: usize = 1024 * 1024;

/// The longest matching line shown, in characters.
const MAX_LINE_CHARS: usize = 500;

/// The most memory the compiled pattern may take.
const MAX_PATTERN_BYTES: usize = 1024 * 1024;

/// How many lines are matched between checks for a stop.
const LINES_PER_CHECK: u64 = 4096;

/// What a search's final path component names.
pub(super) enum Target<'parent, 'root> {
    Directory(ContextDirectory<'root>),
    File(SelectedRegular<'parent, 'root>),
}

/// Why a kept file was not searched.
#[derive(Clone, Copy)]
enum Skip {
    LargeOrBinary,
    HardLinked,
    Unsupported,
    Changed,
}

/// What a search left out, by reason.
#[derive(Default)]
struct Unsearched {
    large_or_binary: usize,
    hard_linked: usize,
    unsupported: usize,
    changed: usize,
    excluded: usize,
    links: usize,
    /// Set when a directory had more than [`MAX_ENTRIES`] entries.
    cut: bool,
}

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
    unsearched: Unsearched,
    /// The other spellings of the directory the search starts at.
    aliases: Aliases,
}

impl RepositoryReads {
    /// Whether `requested` names an excluded file or directory, from what
    /// preparation may select.
    pub(super) fn search_excluded(
        &self,
        requested: &str,
        stop: &Stop,
    ) -> Result<bool, ReadFailure> {
        let Some(resolved) = self.resolved(requested, stop)? else {
            return Ok(true);
        };
        let names = resolved.names();
        let located = match names.split_last() {
            None => self.descend(&[], &[], stop, |_, _| Ok(()), |_| Ok(Located::Found(())))?,
            Some((last, parents)) => self.descend(
                parents,
                &[last],
                stop,
                |_, _| Ok(()),
                |parent| {
                    Ok(match select_target(parent, last, stop)? {
                        Located::Excluded => Located::Excluded,
                        Located::Missing => Located::Missing,
                        Located::Found(_) => Located::Found(()),
                    })
                },
            )?,
        };
        Ok(matches!(located, Located::Excluded))
    }

    pub(super) fn grep(&self, args: &GrepArgs, stop: &Stop) -> Result<String, ReadFailure> {
        let pattern = RegexBuilder::new(args.pattern())
            .case_insensitive(args.ignore_case())
            .size_limit(MAX_PATTERN_BYTES)
            .build()
            .map_err(|error| ReadFailure::Failed(format!("The pattern is not valid: {error}")))?;
        let Some(resolved) = self.resolved(args.path(), stop)? else {
            return Err(ReadFailure::Failed(EXCLUDED.to_owned()));
        };
        let names = resolved.names();
        let aliases = resolved.aliases();
        let mut search = Search {
            reads: self,
            pattern,
            stop,
            shown: String::new(),
            matches: 0,
            files: 0,
            bounded: false,
            unsearched: Unsearched::default(),
            aliases,
        };
        let observed = RefCell::new(Vec::new());
        let rules = RefCell::new(Vec::new());
        let scope_aliases = resolved.aliases();
        let visit = |directory: &ContextDirectory<'_>, scope: &[&str]| {
            search_scope(
                self,
                (directory, scope, &scope_aliases),
                &observed,
                &rules,
                stop,
            )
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
                // A stop during the last file must not pass as a result.
                stop.check()?;
                let guidance = self.turn()?.supply(observed.into_inner())?;
                Ok(guidance + &search.render())
            }
            Located::Missing => Ok(format!("The path {} does not exist.", args.path())),
            Located::Excluded => Err(ReadFailure::Failed(EXCLUDED.to_owned())),
        }
    }
}

/// Selects `last` beneath `parent` without following links: a directory,
/// or else a regular file.
pub(super) fn select_target<'parent, 'root>(
    parent: &'parent ContextDirectory<'root>,
    last: &str,
    stop: &Stop,
) -> Result<Located<Target<'parent, 'root>>, ReadFailure> {
    let (deadline, cancel) = (stop.deadline(), stop.cancel());
    match parent.select_directory(OsStr::new(last), deadline, cancel) {
        Ok(DirectoryContext::Excluded) => Ok(Located::Excluded),
        Ok(DirectoryContext::NotExcluded(directory)) => {
            Ok(Located::Found(Target::Directory(directory)))
        }
        Err(error) if is_not_found_context(&error) => missing(parent, &[last], stop),
        Err(ContextError::Identity(IdentityError::Io(error)))
            if error.kind() == io::ErrorKind::NotADirectory =>
        {
            match parent.select_regular(OsStr::new(last), deadline, cancel) {
                Ok(None) => Ok(Located::Excluded),
                Ok(Some(selected)) => Ok(Located::Found(Target::File(selected))),
                Err(error) => Err(selection_failure(error)),
            }
        }
        Err(error) => Err(context_failure(error)),
    }
}

/// The skip a failure to select a kept file stands for, or `None` when it
/// stops the search.
fn skip_for(error: &SelectionError) -> Option<Skip> {
    match error {
        SelectionError::Profile(RegularFileError::MultipleLinks) => Some(Skip::HardLinked),
        SelectionError::Profile(
            RegularFileError::Unsupported
            | RegularFileError::ChangedMount
            | RegularFileError::InvalidSize,
        )
        | SelectionError::Name(_) => Some(Skip::Unsupported),
        SelectionError::Changed
        | SelectionError::Profile(RegularFileError::Changed | RegularFileError::WrongKind) => {
            Some(Skip::Changed)
        }
        SelectionError::Io(error) if error.kind() == io::ErrorKind::NotFound => Some(Skip::Changed),
        SelectionError::Io(_)
        | SelectionError::Context(_)
        | SelectionError::Kernel(_)
        | SelectionError::Profile(
            RegularFileError::Cancelled | RegularFileError::TimedOut | RegularFileError::Io(_),
        ) => None,
    }
}

/// Adds `directory`'s guidance and ignore rules, at `scope` from the root.
fn search_scope(
    reads: &RepositoryReads,
    (directory, scope, aliases): (&ContextDirectory<'_>, &[&str], &Aliases),
    observed: &RefCell<Vec<(String, Observed)>>,
    rules: &RefCell<Vec<Gitignore>>,
    stop: &Stop,
) -> Result<(), ReadFailure> {
    let source = reads.observe_guidance(directory, scope, aliases, stop)?;
    observed.borrow_mut().push((scope.join("/"), source));
    rules
        .borrow_mut()
        .push(reads.ignore_rules(directory, scope, aliases, stop)?);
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
        match select_target(parent, last, self.stop)? {
            Located::Found(Target::Directory(directory)) => {
                search_scope(
                    self.reads,
                    (&directory, names, &self.aliases),
                    observed,
                    rules,
                    self.stop,
                )?;
                let mut path: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
                self.directory(&directory, &mut path, &mut rules.borrow_mut())?;
            }
            Located::Found(Target::File(selected)) => {
                if let Some(skip) = self.file(&selected, &names.join("/"))? {
                    self.unsearched.count(skip);
                }
            }
            Located::Missing => return Ok(Located::Missing),
            Located::Excluded => return Ok(Located::Excluded),
        }
        Ok(Located::Found(()))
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
        let read = directory
            .entries(deadline, cancel)
            .map_err(context_failure)?;
        self.unsearched.cut |= read.cut;
        let mut entries = read.entries;
        entries.sort_by(|left, right| left.0.as_encoded_bytes().cmp(right.0.as_encoded_bytes()));
        for (name, kind) in entries {
            if self.bounded {
                return Ok(());
            }
            self.stop.check()?;
            let names: Vec<&str> = path.iter().map(String::as_str).collect();
            match self.reads.classify(
                directory,
                &names,
                &self.aliases,
                &name,
                kind,
                rules,
                self.stop,
            )? {
                Entry::Kept {
                    name,
                    is_dir: false,
                } => self.kept_file(directory, path, &name)?,
                Entry::Kept { name, is_dir: true } => {
                    self.kept_directory(directory, path, rules, name)?;
                }
                Entry::Excluded => self.unsearched.excluded += 1,
                Entry::Link(_) => self.unsearched.links += 1,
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
        let skip = match directory.select_regular(OsStr::new(name), deadline, cancel) {
            Ok(None) => {
                self.unsearched.excluded += 1;
                None
            }
            Ok(Some(selected)) => {
                let shown = if path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{}/{name}", path.join("/"))
                };
                self.file(&selected, &shown)?
            }
            Err(error) => Some(skip_for(&error).ok_or_else(|| selection_failure(error))?),
        };
        if let Some(skip) = skip {
            self.unsearched.count(skip);
        }
        Ok(())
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
                rules.push(
                    self.reads
                        .ignore_rules(&child, &scope, &self.aliases, self.stop)?,
                );
                let searched = self.directory(&child, path, rules);
                rules.pop();
                path.pop();
                searched
            }
            Ok(DirectoryContext::Excluded) => {
                self.unsearched.excluded += 1;
                Ok(())
            }
            Err(error) if is_not_found_context(&error) => Ok(()),
            Err(error) => Err(context_failure(error)),
        }
    }

    /// Matches each line of `selected`, shown as `shown`, within the bounds,
    /// or says why the file was skipped.
    fn file(
        &mut self,
        selected: &SelectedRegular<'_, '_>,
        shown: &str,
    ) -> Result<Option<Skip>, ReadFailure> {
        self.files += 1;
        if self.files > MAX_FILES {
            self.bounded = true;
            return Ok(None);
        }
        let content = match selected.acquire_complete(
            &self.reads.reach.kernel,
            MAX_FILE_BYTES,
            self.stop.deadline(),
            self.stop.cancel(),
        ) {
            Ok(content) => content,
            Err(ContentError::TooLarge) => return Ok(Some(Skip::LargeOrBinary)),
            Err(ContentError::Changed) => return Ok(Some(Skip::Changed)),
            Err(ContentError::Selection(error)) => {
                return Ok(Some(
                    skip_for(&error).ok_or_else(|| selection_failure(error))?,
                ));
            }
            Err(error @ ContentError::Storage(_)) => return Err(content_failure(error)),
        };
        let Ok(text) = std::str::from_utf8(content.bytes()) else {
            return Ok(Some(Skip::LargeOrBinary));
        };
        for (number, line) in (1_u64..).zip(text.lines()) {
            if number % LINES_PER_CHECK == 0 {
                self.stop.check()?;
            }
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
                return Ok(None);
            }
            self.shown.push_str(&entry);
            self.matches += 1;
        }
        Ok(None)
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
        notes.extend(self.unsearched.notes());
        if !notes.is_empty() {
            let note = format!("[{}.]\n", notes.join("; "));
            text.push_str(&note);
        }
        text
    }
}

impl Unsearched {
    const fn count(&mut self, skip: Skip) {
        match skip {
            Skip::LargeOrBinary => self.large_or_binary += 1,
            Skip::HardLinked => self.hard_linked += 1,
            Skip::Unsupported => self.unsupported += 1,
            Skip::Changed => self.changed += 1,
        }
    }

    /// One note for each reason that left something out.
    fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.cut {
            notes.push(format!(
                "a directory has more than {MAX_ENTRIES} entries and only the first were searched, so more may match"
            ));
        }
        let counted = [
            (
                self.large_or_binary,
                "files skipped as too large or not text",
            ),
            (
                self.hard_linked,
                "files skipped with more than one hard link",
            ),
            (
                self.unsupported,
                "files skipped that cannot be read safely on this filesystem",
            ),
            (self.changed, "files skipped that changed during the search"),
            (self.excluded, "excluded entries not searched"),
            (self.links, "links not followed"),
        ];
        for (count, why) in counted {
            if count > 0 {
                notes.push(format!("{count} {why}"));
            }
        }
        notes
    }
}

#[cfg(test)]
mod tests;
