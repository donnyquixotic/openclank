//! Storing the `always` rules a crash left without their closure.
//!
//! Resume stores each such rule in the rules file, or learns why it cannot
//! be stored, and hands back what the session-start path closes with a
//! `policy {from_answer}`. Storing is idempotent, so a resume cut before
//! that closure stores the same rules again and closes nothing twice.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::io;
use std::sync::Arc;

use super::GrantStores;

use crate::record::{
    Answer, GrantDecline, Op, Record, RecordBody, Rule, Seq, SessionId, SessionSeq,
};

#[derive(Debug)]
struct SelectionFailure(Arc<io::Error>);

impl fmt::Display for SelectionFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.0.as_ref(), formatter)
    }
}

impl Error for SelectionFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        // Arc's delegated source would hide the original I/O error.
        Some(self.0.as_ref())
    }
}

/// The repository rules file, where an `always` rule is kept.
///
/// The real implementation takes the rules lock, validates the rule as a new
/// rule is validated, merges it, and syncs the file and its directory. A
/// rule already present is synced too before it counts as stored, since a
/// crash after the rename and before the directory sync leaves it visible
/// but not durable.
pub trait Grants {
    /// Stores `rule` durably, or says why it is declined.
    ///
    /// # Errors
    ///
    /// Returns the failure that kept the rule from being shown durable; the
    /// answer then stays pending and nothing is closed for it.
    fn store(&self, rule: &Rule) -> io::Result<Stored>;
}

/// What became of a rule handed to [`Grants::store`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// The rule is in the rules file and durable.
    Stored,
    /// The rule was not stored, and the file is unchanged.
    Declined(GrantDecline),
}

/// An `always` answer whose rule resume stored or declined, which the
/// session-start path closes with `policy {from_answer}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantClosure {
    /// The `approval_answered` record, in the root or a child.
    pub answer: SessionSeq,
    /// Set when the rule was not stored.
    pub declined: Option<GrantDecline>,
}

/// An `always` answer whose rule could not be shown durable; the user is
/// told which grant waits.
#[derive(Debug)]
pub struct PendingGrant {
    /// The `approval_answered` record, in the root or a child.
    pub answer: SessionSeq,
    /// Why the rule could not be shown durable.
    pub error: io::Error,
}

/// The unclosed `always` answers found, and what became of each.
#[derive(Debug, Default)]
pub(super) struct StoredGrants {
    pub(super) closures: Vec<GrantClosure>,
    pub(super) pending: Vec<PendingGrant>,
    /// Calls approved by an answer whose rule was declined, which say so
    /// when resume writes their outcome.
    pub(super) declined_calls: BTreeMap<Op, GrantDecline>,
}

/// Stores the rule of every `always` answer in `records`, the records of
/// `session`, that no `policy {from_answer}` in `root` closes yet. For the
/// root session itself, `root` is `records`.
pub(super) fn store_unclosed(
    records: &[Record],
    session: SessionId,
    root: &[Record],
    factory: &dyn GrantStores,
) -> StoredGrants {
    let closed = closed_answers(root, session);
    let same_repository = repository(records)
        .zip(repository(root))
        .is_some_and(|(child, root)| child == root);
    let mut found = StoredGrants::default();
    let scoped = OnceCell::new();
    for record in records {
        let RecordBody::ApprovalAnswered(answered) = &record.body else {
            continue;
        };
        if answered.answer != Answer::Always || closed.contains(&record.seq) {
            continue;
        }
        let answer = SessionSeq {
            session,
            seq: record.seq,
        };
        let stored = if same_repository {
            match scoped.get_or_init(|| factory.for_session(root, records).map_err(Arc::new)) {
                Ok(grants) => answered
                    .rule
                    .as_ref()
                    .map_or(Ok(Stored::Declined(GrantDecline::Invalid)), |rule| {
                        grants.store(rule)
                    }),
                Err(error) => Err(io::Error::new(
                    error.kind(),
                    SelectionFailure(Arc::clone(error)),
                )),
            }
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the grant's repository does not match the root session",
            ))
        };
        let declined = match stored {
            Ok(Stored::Stored) => None,
            Ok(Stored::Declined(reason)) => Some(reason),
            Err(error) => {
                found.pending.push(PendingGrant { answer, error });
                continue;
            }
        };
        if let Some(reason) = declined {
            found.declined_calls.insert(answered.op, reason);
        }
        found.closures.push(GrantClosure { answer, declined });
    }
    found
}

/// The first Header fixes which repository may receive this session's grants.
fn repository(records: &[Record]) -> Option<&str> {
    records.iter().find_map(|record| match &record.body {
        RecordBody::Header(header) => Some(header.repository.as_str()),
        _ => None,
    })
}

/// Whether an `always` answer in `records`, the records of `session`, has
/// no `policy {from_answer}` in `root` closing it.
pub(crate) fn has_unclosed(records: &[Record], session: SessionId, root: &[Record]) -> bool {
    let closed = closed_answers(root, session);
    records.iter().any(|record| {
        matches!(&record.body, RecordBody::ApprovalAnswered(answered) if answered.answer == Answer::Always)
            && !closed.contains(&record.seq)
    })
}

/// The answers of `session` that a `policy {from_answer}` in `root` closes.
fn closed_answers(root: &[Record], session: SessionId) -> BTreeSet<Seq> {
    root.iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) => policy.from_answer,
            _ => None,
        })
        .filter(|answer| answer.session == session)
        .map(|answer| answer.seq)
        .collect()
}

impl StoredGrants {
    /// Whether every answer looked at was already closed.
    pub(super) const fn is_empty(&self) -> bool {
        self.closures.is_empty() && self.pending.is_empty()
    }

    /// Adds what was found in a child.
    pub(super) fn extend(&mut self, child: Self) {
        self.closures.extend(child.closures);
        self.pending.extend(child.pending);
    }
}

/// What a model is told about a call whose `always` rule was not stored.
pub(super) const fn declined_text(reason: GrantDecline) -> &'static str {
    match reason {
        GrantDecline::Credential => {
            "Not run after a crash; its always rule was not saved, because it now carries a credential."
        }
        GrantDecline::Invalid => {
            "Not run after a crash; its always rule was not saved, because this build does not accept it."
        }
        GrantDecline::NoRoom => {
            "Not run after a crash; its always rule was not saved, because the rules file has no room for it."
        }
    }
}
