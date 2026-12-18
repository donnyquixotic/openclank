//! `/fork`: this session's records, up to a point, copied into a new
//! session that the interface opens in this one's place, as a resume of
//! it. What came before the fork point is the conversation's history only:
//! its cost, `/undo`, agents and checkouts stay with the original.

use std::mem;
use std::path::PathBuf;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::record::{self, Seq};

impl Session {
    /// Writes a fork of this session up to before the record `at`, or of
    /// all of it, then ends this session for it; a copy that can't be
    /// written is refused, and the session goes on.
    pub(super) fn fork(&mut self, at: Option<Seq>) -> Result<(), SessionError> {
        self.take_lasting()?;
        let end = at.map_or(self.records.len(), |at| {
            self.records.partition_point(|record| record.seq < at)
        });
        match record::fork(self.writer.sessions(), &self.records[..end]) {
            Ok(fork) => {
                // This session ends for the fork, which takes its reads.
                let reads = mem::take(&mut self.outside_reads);
                self.emit(EventKind::Forked { fork, reads });
                self.quitting = true;
                Ok(())
            }
            Err(error) => {
                let text = format!("The fork couldn't be written: {error}.");
                self.refuse(Refusal::Fork, &text)
            }
        }
    }

    /// Allows reads beneath `directories` outside the workspace for the
    /// rest of the session, as the session this one was forked from did.
    pub fn keep_reads(&mut self, directories: Vec<PathBuf>) {
        self.outside_reads = directories;
    }
}
