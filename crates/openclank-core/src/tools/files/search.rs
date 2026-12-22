//! `list`, `glob` and `grep`: walks that skip what `.gitignore` ignores, the
//! `.git` directory and secret-excluded paths, and never descend into links.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use ignore::overrides::{Override, OverrideBuilder};
use ignore::{DirEntry, WalkBuilder, WalkState};
use regex::bytes::RegexBuilder;

use super::{FileTools, ReadFailure};
use crate::permissions::Exclusions;
use crate::redact::Redactor;
use crate::tools::{GlobArgs, GrepArgs, MAX_EDIT_BYTES, SHOWN_BYTES, Stop, Stopped};
use crate::workspace::Location;

/// The most entries a listing shows.
const MAX_ENTRIES: usize = 1000;

/// The most paths a `glob` returns.
const MAX_PATHS: usize = 1000;

/// The most matching lines a `grep` returns.
const MAX_MATCHES: usize = 200;

/// The most matches a search collects before it stops looking, so a very
/// broad pattern stays bounded in memory.
const MAX_COLLECTED: usize = 10_000;

/// The longest matching line shown, in characters; the rest is cut.
const MAX_LINE_CHARS: usize = 500;

/// The compiled size a pattern may reach.
const MAX_REGEX_BYTES: usize = 1 << 20;

impl FileTools {
    /// The entries of the directory at `location`, directories marked with
    /// a trailing `/`.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] for a path that is not a directory, a file
    /// system error, or a stop.
    pub fn list(
        &self,
        location: &Location,
        exclusions: &Exclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        if !fs::metadata(location.path())?.is_dir() {
            return Err(ReadFailure::Failed(format!(
                "{} is not a directory; use read to see a file.",
                location.shown()
            )));
        }
        let mut entries = Vec::new();
        let mut unreadable = 0;
        for entry in Self::walker(location.path(), exclusions)
            .max_depth(Some(1))
            .build()
        {
            stop.check()?;
            let Ok(entry) = entry else {
                unreadable += 1;
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            let directory = entry.file_type().is_some_and(|kind| kind.is_dir());
            entries.push(if directory {
                format!("{name}/")
            } else {
                name.into_owned()
            });
        }
        entries.sort();
        let shown = if entries.is_empty() {
            "No entries; ignored files are skipped.\n".to_owned()
        } else {
            bounded(
                &entries,
                MAX_ENTRIES,
                "entries",
                "use glob with a pattern here to find the others",
            )
        };
        Ok(with_unreadable(shown, unreadable))
    }

    /// The paths beneath `location` matching `args`' pattern, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] for an invalid pattern, a file system error,
    /// or a stop.
    pub fn glob(
        &self,
        args: &GlobArgs,
        location: &Location,
        exclusions: &Exclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        fs::metadata(location.path())?;
        let filter = pattern_filter(location, args.pattern())?;
        let walker = Self::walker(location.path(), exclusions);
        let found = Mutex::new(Vec::new());
        let unreadable = walk(&walker, stop, |entry| {
            if entry.file_type().is_some_and(|kind| kind.is_file())
                && !filter.matched(entry.path(), false).is_ignore()
            {
                let modified = entry.metadata().ok().and_then(|data| data.modified().ok());
                let shown = self.shown(entry.path());
                lock(&found).push((modified.unwrap_or(SystemTime::UNIX_EPOCH), shown));
            }
            Step::Next
        })?;
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let paths: Vec<_> = found.into_iter().map(|(_, path)| path).collect();
        let shown = if paths.is_empty() {
            "No files match; ignored files are skipped.\n".to_owned()
        } else {
            bounded(
                &paths,
                MAX_PATHS,
                "paths",
                "narrow the pattern to see the rest",
            )
        };
        Ok(with_unreadable(shown, unreadable))
    }

    /// The lines of text files beneath `location` matching `args`' regular
    /// expression, as `path:line: text`, by path and line.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] for an invalid pattern, a file system error,
    /// or a stop.
    pub fn grep(
        &self,
        args: &GrepArgs,
        location: &Location,
        exclusions: &Exclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        let regex = RegexBuilder::new(args.pattern())
            .case_insensitive(args.ignore_case())
            .size_limit(MAX_REGEX_BYTES)
            .build()
            .map_err(|error| ReadFailure::Failed(format!("The pattern is invalid: {error}")))?;
        fs::metadata(location.path())?;
        let filter = args
            .glob()
            .map(|glob| pattern_filter(location, glob))
            .transpose()?;
        let walker = Self::walker(location.path(), exclusions);
        let found = Mutex::new(Vec::new());
        let too_large = Mutex::new(Vec::new());
        let unreadable = walk(&walker, stop, |entry| {
            if !entry.file_type().is_some_and(|kind| kind.is_file())
                || filter
                    .as_ref()
                    .is_some_and(|filter| filter.matched(entry.path(), false).is_ignore())
            {
                return Step::Next;
            }
            let bytes = match searchable(entry.path()) {
                Ok(Searchable::Text(bytes)) => bytes,
                Ok(Searchable::Binary) => return Step::Next,
                Ok(Searchable::TooLarge) => {
                    lock(&too_large).push(self.shown(entry.path()));
                    return Step::Next;
                }
                Err(_) => return Step::Unreadable,
            };
            let shown = self.shown(entry.path());
            let matches: Vec<_> = bytes
                .split(|byte| *byte == b'\n')
                .enumerate()
                .filter(|(_, line)| regex.is_match(line))
                .take(MAX_MATCHES + 1)
                .map(|(index, line)| (shown.clone(), index + 1, cut(line, &self.redactor)))
                .collect();
            let mut found = lock(&found);
            found.extend(matches);
            if found.len() < MAX_COLLECTED {
                Step::Next
            } else {
                Step::Done
            }
        })?;
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        found.sort();
        let lines: Vec<_> = found
            .into_iter()
            .map(|(path, line, text)| format!("{path}:{line}: {text}"))
            .collect();
        let shown = if lines.is_empty() {
            "No matches; ignored files are skipped.\n".to_owned()
        } else {
            bounded(
                &lines,
                MAX_MATCHES,
                "matches",
                "narrow the path, glob or pattern to see the rest",
            )
        };
        let mut too_large = too_large
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        too_large.sort();
        Ok(with_too_large(
            with_unreadable(shown, unreadable),
            &too_large,
        ))
    }

    /// A walker from `start` that honors `.gitignore` and skips `.git` and
    /// excluded paths.
    fn walker(start: &Path, exclusions: &Exclusions) -> WalkBuilder {
        let mut walker = WalkBuilder::new(start);
        let exclusions = exclusions.clone();
        walker
            .hidden(false)
            .require_git(false)
            .follow_links(false)
            .filter_entry(move |entry| {
                entry.file_name() != ".git" && !exclusions.excludes(entry.path())
            });
        walker
    }

    /// `path` relative to the workspace when inside it.
    fn shown(&self, path: &Path) -> String {
        path.strip_prefix(self.workspace.root())
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

/// What visiting one entry found.
enum Step {
    Next,
    /// The entry could not be read; the walk goes on and says so.
    Unreadable,
    /// Enough was found; the walk ends.
    Done,
}

/// Runs `visit` on every entry across threads until it is done or `stop`
/// says to stop, and returns how many entries could not be read.
fn walk(
    walker: &WalkBuilder,
    stop: &Stop,
    visit: impl Fn(&DirEntry) -> Step + Sync,
) -> Result<usize, Stopped> {
    let stopped = Mutex::new(None);
    let unreadable = AtomicUsize::new(0);
    walker.build_parallel().run(|| {
        Box::new(|entry| {
            if let Err(why) = stop.check() {
                *lock(&stopped) = Some(why);
                return WalkState::Quit;
            }
            match entry.map_or(Step::Unreadable, |entry| visit(&entry)) {
                Step::Next => WalkState::Continue,
                Step::Unreadable => {
                    unreadable.fetch_add(1, Ordering::Relaxed);
                    WalkState::Continue
                }
                Step::Done => WalkState::Quit,
            }
        })
    });
    let stopped = stopped.into_inner().unwrap_or_else(PoisonError::into_inner);
    stopped.map_or_else(|| Ok(unreadable.into_inner()), Err)
}

/// `shown` with a note when `unreadable` entries were skipped, so a search
/// that could not see everything does not read as complete.
fn with_unreadable(mut shown: String, unreadable: usize) -> String {
    let skipped = match unreadable {
        0 => return shown,
        1 => "1 entry could not be read and was skipped".to_owned(),
        count => format!("{count} entries could not be read and were skipped"),
    };
    // Writing to a String cannot fail.
    let _ = writeln!(shown, "[{skipped}.]");
    shown
}

/// The paths beneath `location`, or beside it when it is a file, that
/// `pattern` keeps, in `.gitignore` syntax; a `!` pattern drops what it
/// matches. It is checked after the walk's ignore rules, which it cannot
/// override.
fn pattern_filter(location: &Location, pattern: &str) -> Result<Override, ReadFailure> {
    let invalid =
        |error: ignore::Error| ReadFailure::Failed(format!("The glob is invalid: {error}"));
    let mut builder = OverrideBuilder::new(location.directory());
    builder.add(pattern).map_err(invalid)?;
    builder.build().map_err(invalid)
}

/// Whether grep searches a file.
enum Searchable {
    Text(Vec<u8>),
    Binary,
    /// Over [`MAX_EDIT_BYTES`], so not read.
    TooLarge,
}

fn searchable(path: &Path) -> io::Result<Searchable> {
    if fs::metadata(path)?.len() > MAX_EDIT_BYTES {
        return Ok(Searchable::TooLarge);
    }
    let bytes = fs::read(path)?;
    Ok(if super::text::is_binary(&bytes) {
        Searchable::Binary
    } else {
        Searchable::Text(bytes)
    })
}

/// `shown` with a note naming the files grep skipped for their size, so a
/// search that skipped them does not read as complete.
fn with_too_large(mut shown: String, too_large: &[String]) -> String {
    if !too_large.is_empty() {
        // Writing to a String cannot fail.
        let _ = writeln!(
            shown,
            "[Not searched, larger than {} MiB: {}. Search them with a shell command.]",
            MAX_EDIT_BYTES >> 20,
            too_large.join(", ")
        );
    }
    shown
}

/// A matching line as shown: lossily decoded, without its carriage return,
/// redacted by `redactor`, and then cut to [`MAX_LINE_CHARS`].
fn cut(line: &[u8], redactor: &Redactor) -> String {
    let decoded = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
    let text = redactor.redact(&decoded);
    match text.char_indices().nth(MAX_LINE_CHARS) {
        Some((at, _)) => format!("{} [line cut]", &text[..at]),
        None => text.into_owned(),
    }
}

/// Up to `limit` of `items`, one per line and within [`SHOWN_BYTES`], with
/// a note when more were found.
fn bounded(items: &[String], limit: usize, what: &str, advice: &str) -> String {
    let mut shown = String::new();
    let mut count = 0;
    for item in items.iter().take(limit) {
        if shown.len() + item.len() >= SHOWN_BYTES {
            break;
        }
        shown.push_str(item);
        shown.push('\n');
        count += 1;
    }
    if count < items.len() {
        // Writing to a String cannot fail.
        let _ = writeln!(
            shown,
            "[Showing the first {count} {what} of more; {advice}.]"
        );
    }
    shown
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_that_could_not_be_read_are_counted_under_the_result() {
        let shown = |unreadable| with_unreadable("a.txt\n".to_owned(), unreadable);
        assert_eq!(shown(0), "a.txt\n");
        assert_eq!(
            shown(1),
            "a.txt\n[1 entry could not be read and was skipped.]\n"
        );
        assert_eq!(
            shown(2),
            "a.txt\n[2 entries could not be read and were skipped.]\n"
        );
    }
}
