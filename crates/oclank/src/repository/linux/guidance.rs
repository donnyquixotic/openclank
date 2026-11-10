//! Repository guidance: the `AGENTS.md` of each directory on a read's way
//! from the worktree root. A turn starts from the root's, and a read
//! attaches every source whose state changed since the turn last supplied
//! it, a deletion included, before the file's content. Guidance that cannot
//! be read whole stops the operation; it never counts as absent.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;

use oclank_core::record::ContentHash;
use oclank_core::tools::{ReadFailure, Stop};

use super::{content_failure, selection_failure};
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::procfs::Procfs;

/// The name of a directory's guidance source.
pub(super) const FILE: &str = "AGENTS.md";

/// The largest one source may be.
const MAX_FILE_BYTES: usize = 32 * 1024;

/// The most bytes the distinct sources one turn supplies may hold together.
const MAX_TURN_BYTES: usize = 64 * 1024;

/// What a directory's guidance source holds now.
pub(super) enum Observed {
    Present {
        text: String,
        hash: ContentHash,
    },
    Absent,
    /// The source is excluded, so neither its text nor its path is shown.
    Omitted,
}

/// The state of a source a turn last supplied.
#[derive(Clone, PartialEq, Eq)]
enum Supplied {
    Present { hash: ContentHash, bytes: usize },
    Absent,
}

/// What one turn has supplied, by the scope a source applies to: the
/// directory's path from the worktree root, empty for the root.
#[derive(Default)]
pub(super) struct TurnGuidance {
    latest: HashMap<String, Supplied>,
    bytes: usize,
}

impl TurnGuidance {
    /// Forgets everything an earlier turn supplied.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Supplies `observed`, in order from the root, and returns the text to
    /// attach: each source whose state changed, and a count of omitted ones.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure::Failed`] when the turn's sources together
    /// would pass their bound; nothing is supplied then.
    pub(super) fn supply(
        &mut self,
        observed: Vec<(String, Observed)>,
    ) -> Result<String, ReadFailure> {
        let mut next = self.latest.clone();
        let mut bytes = self.bytes;
        let mut text = String::new();
        let mut omitted = 0_usize;
        for (scope, observed) in observed {
            let supplied = match &observed {
                Observed::Omitted => {
                    omitted += 1;
                    continue;
                }
                Observed::Absent => Supplied::Absent,
                Observed::Present { text, hash } => Supplied::Present {
                    hash: hash.clone(),
                    bytes: text.len(),
                },
            };
            if next.get(&scope) == Some(&supplied) {
                continue;
            }
            bytes = bytes - size(next.get(&scope)) + size(Some(&supplied));
            text.push_str(&labeled(&scope, &observed));
            next.insert(scope, supplied);
        }
        if bytes > MAX_TURN_BYTES {
            return Err(ReadFailure::Failed(format!(
                "Repository guidance for this turn passes {} KiB; shorten the AGENTS.md files.",
                MAX_TURN_BYTES / 1024
            )));
        }
        if omitted > 0 {
            let note = format!("{omitted} guidance source(s) omitted.\n");
            text.push_str(&note);
        }
        self.latest = next;
        self.bytes = bytes;
        Ok(text)
    }
}

const fn size(supplied: Option<&Supplied>) -> usize {
    match supplied {
        Some(Supplied::Present { bytes, .. }) => *bytes,
        Some(Supplied::Absent) | None => 0,
    }
}

/// A source as a prefix or result shows it, labeled by path and scope.
fn labeled(scope: &str, observed: &Observed) -> String {
    let path = if scope.is_empty() {
        FILE.to_owned()
    } else {
        format!("{scope}/{FILE}")
    };
    match observed {
        Observed::Present { text, .. } => {
            let applies = if scope.is_empty() {
                "the whole repository".to_owned()
            } else {
                format!("{scope}/")
            };
            let end = if text.ends_with('\n') { "" } else { "\n" };
            format!("Repository guidance from {path} (applies to {applies}):\n{text}{end}\n")
        }
        Observed::Absent => format!(
            "Guidance source absent: {path}; earlier text from this source no longer applies.\n"
        ),
        Observed::Omitted => String::new(),
    }
}

/// The guidance source of `directory`, read whole without following links.
pub(super) fn observe(
    directory: &ContextDirectory<'_>,
    kernel: &Procfs,
    stop: &Stop,
) -> Result<Observed, ReadFailure> {
    let selected = match directory.select_regular(OsStr::new(FILE), stop.deadline(), stop.cancel())
    {
        Ok(None) => return Ok(Observed::Omitted),
        Ok(Some(selected)) => selected,
        Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Observed::Absent);
        }
        Err(error) => return Err(unselectable(error)),
    };
    content(&selected, kernel, stop)
}

/// Why a guidance source that exists cannot be selected.
pub(super) fn unselectable(error: SelectionError) -> ReadFailure {
    match selection_failure(error) {
        ReadFailure::Failed(why) => {
            ReadFailure::Failed(format!("Repository guidance {FILE} cannot be read: {why}."))
        }
        other => other,
    }
}

/// The text of the selected guidance source `selected`, read whole.
pub(super) fn content(
    selected: &SelectedRegular<'_, '_>,
    kernel: &Procfs,
    stop: &Stop,
) -> Result<Observed, ReadFailure> {
    let unreadable = |why: &str| ReadFailure::Failed(format!("Repository guidance {FILE} {why}."));
    let content = selected
        .acquire_complete(kernel, MAX_FILE_BYTES, stop.deadline(), stop.cancel())
        .map_err(|error| match error {
            ContentError::TooLarge => {
                unreadable(&format!("is larger than {} KiB", MAX_FILE_BYTES / 1024))
            }
            other => content_failure(other),
        })?;
    let text =
        String::from_utf8(content.bytes().to_vec()).map_err(|_| unreadable("is not UTF-8 text"))?;
    Ok(Observed::Present {
        text,
        hash: content.hash().clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn present(text: &str) -> Observed {
        Observed::Present {
            text: text.to_owned(),
            hash: ContentHash::of(text.as_bytes()),
        }
    }

    #[test]
    fn each_source_is_supplied_once_per_state() {
        let mut turn = TurnGuidance::default();
        assert_eq!(
            turn.supply(vec![(String::new(), present("Root rules."))])
                .unwrap(),
            "Repository guidance from AGENTS.md (applies to the whole repository):\nRoot rules.\n\n"
        );
        assert_eq!(
            turn.supply(vec![(String::new(), present("Root rules."))])
                .unwrap(),
            ""
        );
        assert_eq!(
            turn.supply(vec![
                (String::new(), present("Root rules.")),
                ("src".to_owned(), Observed::Absent),
            ])
            .unwrap(),
            "Guidance source absent: src/AGENTS.md; earlier text from this source no longer applies.\n"
        );
        // present-A, absent, present-A supplies all three states.
        let a = || ("lib".to_owned(), present("A\n"));
        let shown = [
            turn.supply(vec![a()]).unwrap(),
            turn.supply(vec![("lib".to_owned(), Observed::Absent)])
                .unwrap(),
            turn.supply(vec![a()]).unwrap(),
        ];
        assert_eq!(
            shown[0],
            "Repository guidance from lib/AGENTS.md (applies to lib/):\nA\n\n"
        );
        assert!(shown[1].starts_with("Guidance source absent: lib/AGENTS.md"));
        assert_eq!(shown[2], shown[0]);
        assert_eq!(
            turn.supply(vec![("hidden".to_owned(), Observed::Omitted)])
                .unwrap(),
            "1 guidance source(s) omitted.\n"
        );
        turn.reset();
        assert_ne!(
            turn.supply(vec![(String::new(), present("Root rules."))])
                .unwrap(),
            ""
        );
    }

    #[test]
    fn a_turns_sources_stay_within_their_bound() {
        let mut turn = TurnGuidance::default();
        let half = "x".repeat(MAX_TURN_BYTES / 2);
        turn.supply(vec![("a".to_owned(), present(&half))]).unwrap();
        turn.supply(vec![("b".to_owned(), present(&half))]).unwrap();
        let refused = turn.supply(vec![("c".to_owned(), present("one more"))]);
        assert!(matches!(refused, Err(ReadFailure::Failed(_))));
        // A refusal supplies nothing, and a deletion frees its share.
        turn.supply(vec![("a".to_owned(), Observed::Absent)])
            .unwrap();
        assert!(
            turn.supply(vec![("c".to_owned(), present("one more"))])
                .is_ok()
        );
        // A changed source replaces its own share.
        let changed = "y".repeat(MAX_TURN_BYTES / 2);
        assert!(
            turn.supply(vec![("b".to_owned(), present(&changed))])
                .is_ok()
        );
    }
}
