//! Settling an edit or a write a crash cut after its intent: the path the
//! intent recorded is compared with the recorded state before and after the
//! change, and `touched` is written only when the path holds the intended
//! result and the record says what it held before. The tool's arguments are
//! never resolved again and nothing is rerun.

use super::Inspector;
use crate::record::{AfterImage, ContentHash, Mode, Preimage, ToolIntent, Touched};

/// What resume finds at the path an interrupted edit or write recorded.
#[expect(
    missing_docs,
    reason = "the variants are the states a path can be found in"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inspected {
    /// A regular file.
    File {
        /// Of the whole file.
        hash: ContentHash,
        /// Whether it is executable, as a Git mode.
        mode: Mode,
    },
    Absent,
    /// Anything else, in words the model reads: another kind of object, a
    /// link on the way, or a failure to look.
    Unavailable(String),
}

/// What resume settles an interrupted edit or write as: the sentence its
/// outcome adds, and the change it carries when the path holds the result.
pub(super) struct Settlement {
    pub(super) found: String,
    pub(super) touched: Option<Touched>,
}

/// The path an intent changes, as its record names it.
enum Target<'a> {
    Existing(&'a Preimage),
    /// A new file, at the one path the intent found absent.
    Created(&'a str),
}

impl<'a> Target<'a> {
    /// The target `intent` records, or `None` when it names none: a
    /// preimage omitted, or a creation without exactly one absent path.
    fn of(intent: &'a ToolIntent) -> Option<Self> {
        match (&intent.preimage, intent.observed_absent.as_slice()) {
            (Some(Some(preimage)), _) => Some(Self::Existing(preimage)),
            (Some(None), [path]) => Some(Self::Created(path)),
            _ => None,
        }
    }

    fn path(&self) -> &'a str {
        match self {
            Self::Existing(preimage) => &preimage.path,
            Self::Created(path) => path,
        }
    }

    /// The state before the change, as `touched` records it; `None` when an
    /// older record did not keep the mode, which is never guessed.
    fn before(&self) -> Option<(Option<&'a ContentHash>, Option<Mode>)> {
        match self {
            Self::Existing(preimage) => {
                preimage.mode.map(|mode| (Some(&preimage.hash), Some(mode)))
            }
            Self::Created(_) => Some((None, None)),
        }
    }

    /// Whether `found` is the state before the change.
    fn holds_before(&self, found: &Inspected) -> bool {
        match (self, found) {
            (Self::Existing(preimage), Inspected::File { hash, mode }) => {
                *hash == preimage.hash && preimage.mode == Some(*mode)
            }
            (Self::Created(_), Inspected::Absent) => true,
            _ => false,
        }
    }
}

/// Compares the path `intent` records with its intended result, through
/// `inspector`.
pub(super) fn settle(intent: &ToolIntent, worktree: &str, inspector: &dyn Inspector) -> Settlement {
    let Some(target) = Target::of(intent) else {
        return Settlement {
            found: "The intent records no path to compare, so nothing was inspected and undo is unavailable for it.".to_owned(),
            touched: None,
        };
    };
    let path = target.path();
    let found = inspector.inspect(worktree, path);
    let Some((after, (before, mode_before))) = intent.after.as_ref().zip(target.before()) else {
        return Settlement {
            found: format!(
                "{}; the intent does not record the state to compare it with, so undo is unavailable for it.",
                described(path, &found)
            ),
            touched: None,
        };
    };
    if holds(&found, after) {
        return Settlement {
            found: format!("{path} holds the intended result, so the change was applied."),
            touched: Some(Touched {
                path: path.to_owned(),
                before: before.cloned(),
                after: Some(after.hash.clone()),
                mode_before,
                mode_after: after.mode,
            }),
        };
    }
    let found = match target {
        _ if matches!(found, Inspected::Unavailable(_)) => format!(
            "{}; whether the change was applied is unknown, so undo is unavailable for it.",
            described(path, &found)
        ),
        _ if !target.holds_before(&found) => format!(
            "{}; this is neither the recorded state before the change nor the intended result, so undo is unavailable for it.",
            described(path, &found)
        ),
        Target::Existing(_) => {
            format!("{path} still holds its previous contents, so the change was not applied.")
        }
        Target::Created(_) => format!("{path} does not exist, so it was not created."),
    };
    Settlement {
        found,
        touched: None,
    }
}

/// Whether `found` is the intended result; an intent that kept the file's
/// permissions compares its contents alone.
fn holds(found: &Inspected, after: &AfterImage) -> bool {
    matches!(found, Inspected::File { hash, mode } if *hash == after.hash && after.mode.is_none_or(|intended| intended == *mode))
}

/// What was found at `path`, exactly, in words the model reads.
fn described(path: &str, found: &Inspected) -> String {
    match found {
        Inspected::File { hash, mode } => format!(
            "{path} holds a file with mode {} and contents hashing to {}",
            mode.as_str(),
            hash.as_str()
        ),
        Inspected::Absent => format!("{path} does not exist"),
        Inspected::Unavailable(why) => format!("{path} could not be inspected: {why}"),
    }
}
