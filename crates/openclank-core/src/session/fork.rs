//! `/fork`: this session's records, up to a point, copied into a new
//! session that the interface opens in this one's place, as a resume of
//! it. What came before the fork point is the conversation's history only:
//! its cost, `/undo`, agents and checkouts stay with the original.

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::record::{self, Record, RecordBody, Seq};

impl Session {
    /// Writes a fork of this session up to before the record `at`, or of
    /// all of it, then ends this session for it; a copy that can't be
    /// written is refused, and the session goes on.
    pub(super) fn fork(&mut self, at: Option<Seq>) -> Result<(), SessionError> {
        let end = at.map_or(self.records.len(), |at| {
            self.records.partition_point(|record| record.seq < at)
        });
        match record::fork(self.writer.sessions(), &self.records[..end]) {
            Ok(fork) => {
                self.emit(EventKind::Forked(fork));
                self.quitting = true;
                Ok(())
            }
            Err(error) => {
                let text = format!("The fork couldn't be written: {error}.");
                self.refuse(Refusal::Fork, &text)
            }
        }
    }
}

/// The records after a fork's point, or all of them in a session that is
/// no fork: what this session's cost, `/undo`, agents and checkouts come
/// from.
pub(super) fn since_fork(records: &[Record]) -> &[Record] {
    let at = match records.first().map(|record| &record.body) {
        Some(RecordBody::Header(header)) => header.forked.map(|forked| forked.at),
        _ => None,
    };
    at.map_or(records, |at| {
        &records[records.partition_point(|record| record.seq <= at)..]
    })
}
