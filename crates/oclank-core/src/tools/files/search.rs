//! `list`, `glob` and `grep`: walks that skip what `.gitignore` ignores, the
//! `.git` directory and secret-excluded paths, and never descend into links.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use ignore::overrides::OverrideBuilder;
use ignore::{DirEntry, WalkBuilder, WalkState};
use regex::bytes::RegexBuilder;

use super::{FileTools, ReadFailure};
use crate::permissions::SecretExclusions;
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

/// How much of a file is checked for a NUL byte to tell binary from text.
const BINARY_PROBE: usize = 8 * 1024;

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
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        if !fs::metadata(location.path())?.is_dir() {
            return Err(ReadFailure::Failed(format!(
                "{} is not a directory; use read to see a file.",
                location.shown()
            )));
        }
        let mut entries = Vec::new();
        for entry in self
            .walker(location.path(), exclusions)
            .max_depth(Some(1))
            .build()
        {
            stop.check()?;
            let Ok(entry) = entry else { continue };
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
        Ok(bounded(
            &entries,
            MAX_ENTRIES,
            "entries",
            "list a subdirectory",
        ))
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
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        let mut walker = self.walker(location.path(), exclusions);
        walker.overrides(pattern_filter(location.path(), args.pattern())?);
        let found = Mutex::new(Vec::new());
        walk(&walker, stop, |entry| {
            if entry.file_type().is_some_and(|kind| kind.is_file()) {
                let modified = entry.metadata().ok().and_then(|data| data.modified().ok());
                let shown = self.shown(entry.path());
                lock(&found).push((modified.unwrap_or(SystemTime::UNIX_EPOCH), shown));
            }
            true
        })?;
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let paths: Vec<_> = found.into_iter().map(|(_, path)| path).collect();
        if paths.is_empty() {
            return Ok("No files match.".to_owned());
        }
        Ok(bounded(&paths, MAX_PATHS, "paths", "narrow the pattern"))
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
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        let regex = RegexBuilder::new(args.pattern())
            .case_insensitive(args.ignore_case())
            .size_limit(MAX_REGEX_BYTES)
            .build()
            .map_err(|error| ReadFailure::Failed(format!("The pattern is invalid: {error}")))?;
        let mut walker = self.walker(location.path(), exclusions);
        if let Some(glob) = args.glob() {
            walker.overrides(pattern_filter(location.path(), glob)?);
        }
        let found = Mutex::new(Vec::new());
        walk(&walker, stop, |entry| {
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                return true;
            }
            let Some(bytes) = text_file(entry.path()) else {
                return true;
            };
            let shown = self.shown(entry.path());
            let matches: Vec<_> = bytes
                .split(|byte| *byte == b'\n')
                .enumerate()
                .filter(|(_, line)| regex.is_match(line))
                .take(MAX_MATCHES + 1)
                .map(|(index, line)| (shown.clone(), index + 1, cut(line)))
                .collect();
            let mut found = lock(&found);
            found.extend(matches);
            found.len() < MAX_COLLECTED
        })?;
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        if found.is_empty() {
            return Ok("No matches.".to_owned());
        }
        found.sort();
        let lines: Vec<_> = found
            .into_iter()
            .map(|(path, line, text)| format!("{path}:{line}: {text}"))
            .collect();
        Ok(bounded(
            &lines,
            MAX_MATCHES,
            "matches",
            "narrow the path, glob or pattern",
        ))
    }

    /// A walker from `start` that honors `.gitignore` and skips `.git` and
    /// excluded paths.
    fn walker(&self, start: &Path, exclusions: &SecretExclusions) -> WalkBuilder {
        let mut walker = WalkBuilder::new(start);
        let workspace = self.workspace.clone();
        let exclusions = exclusions.clone();
        walker
            .hidden(false)
            .require_git(false)
            .follow_links(false)
            .filter_entry(move |entry| {
                entry.file_name() != ".git"
                    && !workspace.is_excluded_path(entry.path(), &exclusions)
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

/// Runs `visit` on every entry across threads until it returns false or
/// `stop` says to stop.
fn walk(
    walker: &WalkBuilder,
    stop: &Stop,
    visit: impl Fn(&DirEntry) -> bool + Sync,
) -> Result<(), Stopped> {
    let stopped = Mutex::new(None);
    walker.build_parallel().run(|| {
        Box::new(|entry| {
            if let Err(why) = stop.check() {
                *lock(&stopped) = Some(why);
                return WalkState::Quit;
            }
            match entry {
                Ok(entry) if !visit(&entry) => WalkState::Quit,
                Ok(_) | Err(_) => WalkState::Continue,
            }
        })
    });
    let stopped = stopped.into_inner().unwrap_or_else(PoisonError::into_inner);
    stopped.map_or(Ok(()), Err)
}

/// A filter that keeps only the paths beneath `root` matching `pattern`, in
/// `.gitignore` syntax.
fn pattern_filter(root: &Path, pattern: &str) -> Result<ignore::overrides::Override, ReadFailure> {
    let invalid =
        |error: ignore::Error| ReadFailure::Failed(format!("The glob is invalid: {error}"));
    let mut builder = OverrideBuilder::new(root);
    builder.add(pattern).map_err(invalid)?;
    builder.build().map_err(invalid)
}

/// The bytes of a file small enough to search that holds no NUL in its first
/// part, which marks it binary.
fn text_file(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > MAX_EDIT_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let probe = &bytes[..bytes.len().min(BINARY_PROBE)];
    (!probe.contains(&0)).then_some(bytes)
}

/// A matching line as shown: lossily decoded, without its carriage return,
/// and cut to [`MAX_LINE_CHARS`].
fn cut(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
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
