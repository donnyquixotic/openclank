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
use crate::tools::{GlobArgs, GrepArgs, MAX_EDIT_BYTES, Stop, Stopped};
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
        let shown = bounded(&entries, MAX_ENTRIES, "entries", "list a subdirectory");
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
            "No files match.\n".to_owned()
        } else {
            bounded(&paths, MAX_PATHS, "paths", "narrow the pattern")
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
        let unreadable = walk(&walker, stop, |entry| {
            if !entry.file_type().is_some_and(|kind| kind.is_file())
                || filter
                    .as_ref()
                    .is_some_and(|filter| filter.matched(entry.path(), false).is_ignore())
            {
                return Step::Next;
            }
            let bytes = match text_file(entry.path()) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return Step::Next,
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
            "No matches.\n".to_owned()
        } else {
            bounded(
                &lines,
                MAX_MATCHES,
                "matches",
                "narrow the path, glob or pattern",
            )
        };
        Ok(with_unreadable(shown, unreadable))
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
    if unreadable > 0 {
        // Writing to a String cannot fail.
        let _ = writeln!(
            shown,
            "[{unreadable} entries could not be read and were skipped.]"
        );
    }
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

/// The bytes of a file small enough to search that is not binary.
fn text_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if fs::metadata(path)?.len() > MAX_EDIT_BYTES {
        return Ok(None);
    }
    let bytes = fs::read(path)?;
    Ok((!super::text::is_binary(&bytes)).then_some(bytes))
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

/// Up to `limit` of `items`, one per line, with a note when more were found.
fn bounded(items: &[String], limit: usize, what: &str, advice: &str) -> String {
    let mut shown = items[..items.len().min(limit)].join("\n");
    shown.push('\n');
    if items.len() > limit {
        // Writing to a String cannot fail.
        let _ = writeln!(
            shown,
            "[Showing the first {limit} {what} of more; {advice} to see the rest.]"
        );
    }
    shown
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
