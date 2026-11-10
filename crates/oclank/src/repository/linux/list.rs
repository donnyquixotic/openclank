//! `list`: one directory's entries beneath the worktree, sorted by name,
//! directories marked with a final `/`. Entries the repository's
//! `.gitignore` files ignore, `.git`, excluded entries, and links or other
//! kinds are left out and only counted; excluded names are never shown.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use oclank_core::tools::{ListArgs, ReadFailure, Stop};

use super::resolve::{Aliases, link_failure};
use super::{
    EXCLUDED, Located, RepositoryReads, content_failure, context_failure, selection_failure,
};
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::DirectoryContext;
use crate::filesystem::identity::context::descendants::entries::{EntryKind, MAX_ENTRIES};
use crate::filesystem::identity::context::descendants::regular::SelectionError;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;

/// The most entries one listing shows.
const MAX_SHOWN: usize = 1000;

/// The most bytes one listing shows, its closing note included.
const MAX_SHOWN_BYTES: usize = 32 * 1024;

/// The bytes kept for the closing note, which states every count it can.
const NOTE_RESERVE: usize = 256;

/// The largest `.gitignore` a listing reads.
const MAX_IGNORE_BYTES: usize = 256 * 1024;

/// The name of a directory's ignore rules.
const IGNORE_FILE: &str = ".gitignore";

/// How a link entry is listed.
enum Linked {
    Shown(String),
    Excluded,
    /// It leaves the worktree, dangles, loops or is refused otherwise.
    Unresolved,
}

/// Why entries were left out of a listing.
#[derive(Default)]
struct Omitted {
    ignored: usize,
    excluded: usize,
    other: usize,
}

impl RepositoryReads {
    /// Whether `requested` names an excluded directory, from metadata alone.
    pub(super) fn list_excluded(&self, requested: &str, stop: &Stop) -> Result<bool, ReadFailure> {
        let Some(resolved) = self.resolved(requested, stop)? else {
            return Ok(true);
        };
        let names = resolved.names();
        let located = self.descend(&names, &[], stop, |_, _| Ok(()), |_| Ok(Located::Found(())))?;
        Ok(matches!(located, Located::Excluded))
    }

    pub(super) fn list(&self, args: &ListArgs, stop: &Stop) -> Result<String, ReadFailure> {
        let Some(resolved) = self.resolved(args.path(), stop)? else {
            return Err(ReadFailure::Failed(EXCLUDED.to_owned()));
        };
        let names = resolved.names();
        let aliases = resolved.aliases();
        let mut observed = Vec::new();
        let rules = RefCell::new(Vec::new());
        let visit = |directory: &ContextDirectory<'_>, scope: &[&str]| {
            observed.push((
                scope.join("/"),
                self.observe_guidance(directory, scope, &aliases, stop)?,
            ));
            rules
                .borrow_mut()
                .push(self.ignore_rules(directory, scope, &aliases, stop)?);
            Ok(())
        };
        let located = self.descend(&names, &[], stop, visit, |directory| {
            self.entries(directory, &names, &aliases, &rules.borrow(), stop)
                .map(Located::Found)
        });
        match located? {
            Located::Found(shown) => Ok(self.turn()?.supply(observed)? + &shown),
            Located::Missing => Ok(format!("The directory {} does not exist.", args.path())),
            Located::Excluded => Err(ReadFailure::Failed(EXCLUDED.to_owned())),
        }
    }

    /// The listing of `directory`, at `names` from the root, under `rules`
    /// from the root down to it.
    fn entries(
        &self,
        directory: &ContextDirectory<'_>,
        names: &[&str],
        aliases: &Aliases,
        rules: &[Gitignore],
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let read = directory
            .entries(deadline, cancel)
            .map_err(context_failure)?;
        let mut omitted = Omitted::default();
        let mut shown: Vec<String> = Vec::new();
        let mut entries = read.entries;
        entries.sort_by(|left, right| left.0.as_encoded_bytes().cmp(right.0.as_encoded_bytes()));
        for (name, kind) in entries {
            stop.check()?;
            match self.classify(directory, names, aliases, &name, kind, rules, stop)? {
                Entry::Kept { name, is_dir } => {
                    shown.push(if is_dir { format!("{name}/") } else { name });
                }
                Entry::Link(name) => match self.linked(names, &name, stop)? {
                    Linked::Shown(entry) => shown.push(entry),
                    Linked::Excluded => omitted.excluded += 1,
                    Linked::Unresolved => omitted.other += 1,
                },
                Entry::Ignored => omitted.ignored += 1,
                Entry::Excluded => omitted.excluded += 1,
                Entry::Other => omitted.other += 1,
            }
        }
        Ok(render(&shown, &omitted, read.cut))
    }

    /// How the link `name` in the directory at `names` from the root is
    /// listed: as `name -> target`, its target resolved from the
    /// worktree, with `/` for a directory.
    fn linked(&self, names: &[&str], name: &str, stop: &Stop) -> Result<Linked, ReadFailure> {
        let mut path = names.to_vec();
        path.push(name);
        let Some(resolved) = (match self.resolved_names(&path, stop) {
            Ok(resolved) => resolved,
            Err(ReadFailure::Stopped(stopped)) => return Err(stopped.into()),
            Err(_) => return Ok(Linked::Unresolved),
        }) else {
            return Ok(Linked::Excluded);
        };
        let expanded = resolved.names();
        let Some((last, parents)) = expanded.split_last() else {
            return Ok(Linked::Shown(format!("{name} -> /")));
        };
        let found = self.descend(
            parents,
            &[last],
            stop,
            |_, _| Ok(()),
            |parent| {
                super::grep::select_target(parent, last, stop).map(|target| match target {
                    Located::Found(super::grep::Target::Directory(_)) => Located::Found(true),
                    Located::Found(super::grep::Target::File(_)) => Located::Found(false),
                    Located::Missing => Located::Missing,
                    Located::Excluded => Located::Excluded,
                })
            },
        );
        Ok(match found {
            Ok(Located::Found(true)) => Linked::Shown(format!("{name} -> {}/", resolved.stored())),
            Ok(Located::Found(false)) => Linked::Shown(format!("{name} -> {}", resolved.stored())),
            Ok(Located::Excluded) => Linked::Excluded,
            Err(ReadFailure::Stopped(stopped)) => return Err(stopped.into()),
            Ok(Located::Missing) | Err(_) => Linked::Unresolved,
        })
    }

    /// The `.gitignore` rules of `directory`, at `scope` from the root; an
    /// absent or excluded file has none, and an excluded one is never read.
    pub(super) fn ignore_rules(
        &self,
        directory: &ContextDirectory<'_>,
        scope: &[&str],
        aliases: &Aliases,
        stop: &Stop,
    ) -> Result<Gitignore, ReadFailure> {
        let unreadable =
            |why: String| ReadFailure::Failed(format!("The ignore rules {IGNORE_FILE} {why}."));
        if self.excludes_file(scope, aliases, IGNORE_FILE) {
            return Ok(Gitignore::empty());
        }
        // Git does not follow a linked ignore file, so it holds no rules.
        if directory
            .link_text(OsStr::new(IGNORE_FILE), stop.deadline(), stop.cancel())
            .map_err(link_failure)?
            .is_some()
        {
            return Ok(Gitignore::empty());
        }
        let selected =
            match directory.select_regular(OsStr::new(IGNORE_FILE), stop.deadline(), stop.cancel())
            {
                Ok(None) => return Ok(Gitignore::empty()),
                Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Gitignore::empty());
                }
                Err(error) => {
                    return Err(match selection_failure(error) {
                        ReadFailure::Failed(why) => unreadable(format!("cannot be read: {why}")),
                        other => other,
                    });
                }
                Ok(Some(selected)) => selected,
            };
        let content = selected
            .acquire_complete(
                &self.reach.kernel,
                MAX_IGNORE_BYTES,
                stop.deadline(),
                stop.cancel(),
            )
            .map_err(|error| match error {
                ContentError::TooLarge => {
                    unreadable(format!("is larger than {} KiB", MAX_IGNORE_BYTES / 1024))
                }
                other => content_failure(other),
            })?;
        let mut builder = GitignoreBuilder::new(Path::new(&self.worktree).join(scope.join("/")));
        let text = String::from_utf8_lossy(content.bytes());
        // Git, like the matcher's own file loader, skips a leading BOM.
        for line in text.strip_prefix('\u{feff}').unwrap_or(&text).lines() {
            // A malformed rule is skipped, as Git does.
            builder.add_line(None, &literal_braces(line)).ok();
        }
        builder
            .build()
            .map_err(|error| unreadable(format!("cannot be used: {error}")))
    }
}

/// How a listing or search treats one entry.
pub(super) enum Entry {
    Kept {
        name: String,
        is_dir: bool,
    },
    Ignored,
    Excluded,
    /// A symbolic link, which a listing resolves and a search does not
    /// follow.
    Link(String),
    /// Another kind, or a name that is not UTF-8.
    Other,
}

impl RepositoryReads {
    /// How the entry `name` of `directory`, at `names` from the root, is
    /// treated under `rules` from the root down to it.
    #[expect(
        clippy::too_many_arguments,
        reason = "an entry is classified by where it is, under which rules, as which spellings"
    )]
    pub(super) fn classify(
        &self,
        directory: &ContextDirectory<'_>,
        names: &[&str],
        aliases: &Aliases,
        name: &OsStr,
        kind: EntryKind,
        rules: &[Gitignore],
        stop: &Stop,
    ) -> Result<Entry, ReadFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let Some(text) = name.to_str() else {
            return Ok(Entry::Other);
        };
        let is_dir = kind == EntryKind::Directory;
        let mut path: Vec<&str> = names.to_vec();
        path.push(text);
        if text == ".git" || ignored(rules, &self.worktree, &path, is_dir) {
            return Ok(Entry::Ignored);
        }
        if self.excluded_beneath(aliases, &path) {
            return Ok(Entry::Excluded);
        }
        let hidden = match kind {
            EntryKind::Other => return Ok(Entry::Other),
            EntryKind::Link => return Ok(Entry::Link(text.to_owned())),
            EntryKind::File => {
                self.excluded(&path)
                    || directory
                        .excludes_missing_names([name], deadline, cancel)
                        .map_err(context_failure)?
            }
            EntryKind::Directory => {
                self.excluded(&path)
                    || matches!(
                        directory
                            .select_directory(name, deadline, cancel)
                            .map_err(context_failure)?,
                        DirectoryContext::Excluded
                    )
            }
        };
        Ok(if hidden {
            Entry::Excluded
        } else {
            Entry::Kept {
                name: text.to_owned(),
                is_dir,
            }
        })
    }
}

/// `line` with its braces escaped outside escapes and character classes.
/// Git's patterns have no brace alternation, and the matcher expands nested
/// groups recursively, so a deeply nested rule could otherwise exhaust the
/// stack.
fn literal_braces(line: &str) -> String {
    let mut escaped = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(next) = rest.chars().next() {
        let taken = match next {
            '\\' => rest.chars().take(2).map(char::len_utf8).sum(),
            // A class's members are literal, braces included.
            '[' => class_len(rest).unwrap_or(1),
            '{' | '}' => {
                escaped.push('\\');
                1
            }
            _ => next.len_utf8(),
        };
        escaped.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    escaped
}

/// The length of the character class that `pattern` opens with `[`, its
/// closing `]` included, or `None` when it is not closed.
fn class_len(pattern: &str) -> Option<usize> {
    let after = &pattern[1..];
    let body = after.strip_prefix(['!', '^']).unwrap_or(after);
    // A `]` first in the class is a member, not its end.
    let first = usize::from(body.starts_with(']'));
    let end = body[first..].find(']')?;
    Some(pattern.len() - body.len() + first + end + 1)
}

/// Whether the deepest rule set that decides `path` ignores it.
fn ignored(rules: &[Gitignore], worktree: &str, path: &[&str], is_dir: bool) -> bool {
    let absolute: PathBuf = Path::new(worktree).join(path.join("/"));
    for set in rules.iter().rev() {
        match set.matched(&absolute, is_dir) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => {}
        }
    }
    false
}

/// The listing's lines, within its bounds, and what it left out.
fn render(shown: &[String], omitted: &Omitted, cut: bool) -> String {
    let mut text = String::new();
    let mut count = 0;
    for name in shown {
        if count == MAX_SHOWN || text.len() + name.len() + 1 > MAX_SHOWN_BYTES - NOTE_RESERVE {
            break;
        }
        text.push_str(name);
        text.push('\n');
        count += 1;
    }
    if shown.is_empty() {
        text.push_str("The directory has no entries to show.\n");
    }
    let mut notes = Vec::new();
    if count < shown.len() {
        notes.push(format!(
            "{} more entries not shown; list a narrower directory",
            shown.len() - count
        ));
    }
    if cut {
        notes.push(format!(
            "the directory has more than {MAX_ENTRIES} entries; only the first were read"
        ));
    }
    if omitted.ignored > 0 {
        notes.push(format!("{} ignored", omitted.ignored));
    }
    if omitted.excluded > 0 {
        notes.push(format!("{} excluded", omitted.excluded));
    }
    if omitted.other > 0 {
        notes.push(format!("{} links or other kinds", omitted.other));
    }
    if !notes.is_empty() {
        let note = format!("[Omitted: {}.]\n", notes.join("; "));
        text.push_str(&note);
    }
    text
}

#[cfg(test)]
mod tests;
