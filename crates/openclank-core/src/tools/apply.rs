//! What an edit or a write changes, computed from the target's bytes alone:
//! the edit's one exact replacement, classified when it cannot apply, and
//! the description shown before the change is saved.

use std::borrow::Cow;
use std::io;
use std::time::Duration;

use memchr::memmem;
use similar::{ChangeTag, TextDiff};

use super::{EditArgs, WriteCall};
use crate::record::EditClass;

/// Lines of unchanged context around each changed run in a description.
const CONTEXT_LINES: usize = 3;

/// How long a description refines its diff before it settles for coarser
/// runs, which are still a correct diff.
const DIFF_TIME: Duration = Duration::from_millis(500);

/// The file `before` with the one occurrence of `args`' `old_string`
/// replaced by its `new_string`, every other byte kept as it is.
///
/// # Errors
///
/// Returns a classified [`WriteFailure::Edit`]: `malformed` when
/// `old_string` is empty or equals `new_string`, `no_match` when it does
/// not occur in `before`, and `ambiguous` when it occurs more than once,
/// overlapping occurrences included.
pub(crate) fn apply_edit(args: &EditArgs, before: &[u8]) -> Result<Vec<u8>, WriteFailure> {
    let (old, new) = (args.old_string(), args.new_string());
    if old.is_empty() {
        return Err(malformed("old_string is empty"));
    }
    if old == new {
        return Err(malformed("old_string and new_string are identical"));
    }
    // `read` shows a file with Windows line endings without their `\r`, so
    // the model's lines end in a bare `\n`; they match the file's own
    // endings, and what replaces them ends its lines the same way.
    let windows = |text: &str| text.replace("\r\n", "\n").replace('\n', "\r\n");
    let (old, new) = if old.contains('\n')
        && !old.contains('\r')
        && memmem::find(before, b"\r\n").is_some()
        && memmem::find(before, old.as_bytes()).is_none()
    {
        (Cow::Owned(windows(old)), Cow::Owned(windows(new)))
    } else {
        (Cow::Borrowed(old), Cow::Borrowed(new))
    };
    let finder = memmem::Finder::new(old.as_bytes());
    let path = args.path();
    // Each search is linear, so a repetitive file and string cannot make
    // the check quadratic; an occurrence overlapping the first still makes
    // the edit ambiguous.
    let first = finder.find(before);
    let second = first.and_then(|at| finder.find(&before[at + 1..]));
    match (first, second) {
        (Some(at), None) => Ok([&before[..at], new.as_bytes(), &before[at + old.len()..]].concat()),
        (None, _) => Err(edit_failure(
            EditClass::NoMatch,
            format!(
                "old_string was not found in {path}; read the file again and copy the text exactly (edit class: no_match)."
            ),
        )),
        (Some(_), Some(_)) => Err(edit_failure(
            EditClass::Ambiguous,
            format!(
                "old_string occurs {} times in {path}; include enough surrounding text to make it unique (edit class: ambiguous).",
                occurrences(old.as_bytes(), before)
            ),
        )),
    }
}

/// The occurrences of the nonempty `needle` in `haystack`, overlapping
/// ones included, counted in one linear pass (Knuth-Morris-Pratt).
fn occurrences(needle: &[u8], haystack: &[u8]) -> usize {
    // `borders[i]` is the length of the longest proper prefix of
    // `needle[..=i]` that is also its suffix.
    let mut borders = vec![0; needle.len()];
    let mut border = 0;
    for (end, &byte) in needle.iter().enumerate().skip(1) {
        while border > 0 && byte != needle[border] {
            border = borders[border - 1];
        }
        if byte == needle[border] {
            border += 1;
        }
        borders[end] = border;
    }
    let (mut matched, mut count) = (0, 0);
    for &byte in haystack {
        while matched > 0 && byte != needle[matched] {
            matched = borders[matched - 1];
        }
        if byte == needle[matched] {
            matched += 1;
        }
        if matched == needle.len() {
            count += 1;
            matched = borders[matched - 1];
        }
    }
    count
}

/// The failure of a change to `path`, as the model wrote it, that this
/// session has not read.
#[must_use]
pub(crate) fn not_read(path: &str) -> WriteFailure {
    edit_failure(
        EditClass::Stale,
        format!("{path} was not read in this session; read it before editing (edit class: stale)."),
    )
}

/// The failure of a change to `path`, as the model wrote it, whose file no
/// longer matches its last read.
#[must_use]
pub(crate) fn changed_since_read(path: &str) -> WriteFailure {
    edit_failure(
        EditClass::Stale,
        format!(
            "{path} changed since it was last read; read it again before editing (edit class: stale)."
        ),
    )
}

/// The failure of a change to a file larger than an edit replaces.
#[must_use]
pub(crate) fn too_large_to_edit() -> WriteFailure {
    WriteFailure::Refused("File is too large to edit.".to_owned())
}

/// The description of `call`'s change from `before`, `None` for a new
/// file, to `after`: a header naming the tool, the path as the model
/// wrote it and the lines added and removed, or a new file's lines, then a
/// unified diff of the changed lines with three lines of
/// context. Lines are compared after lossy UTF-8 decoding, which only the
/// description sees.
#[must_use]
pub(crate) fn describe(call: &WriteCall, before: Option<&[u8]>, after: &[u8]) -> String {
    let path = call.path();
    let old = String::from_utf8_lossy(before.unwrap_or_default());
    let new = String::from_utf8_lossy(after);
    let diff = TextDiff::configure()
        .timeout(DIFF_TIME)
        .diff_lines(&*old, &*new);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut description = match (call, before) {
        (WriteCall::Edit(_), _) => format!("edit {path} (+{added} -{removed})\n"),
        (WriteCall::Write(_), Some(_)) => format!("write {path} (+{added} -{removed})\n"),
        (WriteCall::Write(_), None) => match line_count(after) {
            1 => format!("write {path} (new file, 1 line)\n"),
            lines => format!("write {path} (new file, {lines} lines)\n"),
        },
    };
    description.push_str(
        &diff
            .unified_diff()
            .context_radius(CONTEXT_LINES)
            .missing_newline_hint(true)
            .to_string(),
    );
    description
}

/// The lines of `bytes`, a last one without a newline included.
fn line_count(bytes: &[u8]) -> usize {
    let unterminated = !bytes.is_empty() && !bytes.ends_with(b"\n");
    memchr::memchr_iter(b'\n', bytes).count() + usize::from(unterminated)
}

fn malformed(what: &str) -> WriteFailure {
    edit_failure(
        EditClass::Malformed,
        format!("{what} (edit class: malformed)."),
    )
}

const fn edit_failure(class: EditClass, message: String) -> WriteFailure {
    WriteFailure::Edit { class, message }
}

/// Why an edit or a write cannot apply before its intent.
#[derive(Debug, thiserror::Error)]
pub enum WriteFailure {
    /// Classified for the edit's reliability: `no_match`, `ambiguous`,
    /// `stale` or `malformed`, with the guidance the model receives.
    #[error("{message}")]
    Edit {
        /// Never `applied`.
        class: EditClass,
        /// Names the class.
        message: String,
    },
    /// A refusal of the file's kind or size, as fixed text without content.
    #[error("{0}")]
    Refused(String),
    /// The model is told the error's kind.
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests;
