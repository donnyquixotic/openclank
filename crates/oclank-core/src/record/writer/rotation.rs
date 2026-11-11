//! Segment rotation publishes its successor from a durable declaration before changing writers.

use super::{WriteError, Writer, create, io_damage};
use crate::record::durable::{encode_line, publish_segment};
use crate::record::{
    GitDirectories, Header, Layout, Record, RecordBody, SCHEMA, SegmentClosed, Seq,
};

impl Writer {
    /// Closes the open segment and continues in a new one.
    ///
    /// The engine calls this only between operations. The closing record
    /// carries the successor's header, so a crash at any step is completed
    /// from evidence by the next opener.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when any step fails.
    pub fn rotate(&mut self) -> Result<(), WriteError> {
        self.rotate_records().map(|_| ())
    }

    pub(in crate::record) fn rotate_records(&mut self) -> Result<[Record; 2], WriteError> {
        self.check_usable()?;
        self.rotate_header(self.header.clone())
    }

    pub(in crate::record) fn rotate_with_git(
        &mut self,
        git: GitDirectories,
    ) -> Result<[Record; 2], WriteError> {
        self.check_usable()?;
        if self.header.git.is_some() {
            return Err(WriteError::GitAlreadyBound);
        }
        create::validate_identity(
            &self.header.repository,
            &self.header.worktree,
            Some(&git),
            &self.redactor,
        )?;
        let mut header = self.header.clone();
        header.git = Some(git);
        self.rotate_header(header)
    }

    fn rotate_header(&mut self, mut header: Header) -> Result<[Record; 2], WriteError> {
        let segment = self.header.segment + 1;
        let first_seq = Seq(self.next_seq.0 + 1);
        header.schema = SCHEMA;
        header.segment = segment;
        header.previous = Some(Layout::segment_name(self.header.segment));
        header.first_seq = first_seq;
        let next_header = Record {
            seq: first_seq,
            at: self.effects.now(),
            body: RecordBody::Header(header.clone()),
            redacted: false,
        };
        let line = encode_line(&next_header)
            .map_err(|error| self.damaged(format!("serializing: {error}")))?;
        let closed = self.append(RecordBody::SegmentClosed(SegmentClosed {
            next: Layout::segment_name(segment),
            next_header: Box::new(next_header.clone()),
        }))?;
        let file = publish_segment(self.effects.as_ref(), &self.layout, segment, &line)
            .and_then(|()| self.effects.open_append(&self.layout.segment(segment)))
            .map_err(|error| self.damaged(io_damage("rotating", &error)))?;
        self.file = file;
        self.header = header;
        self.next_seq = Seq(first_seq.0 + 1);
        self.segment_bytes = line.len() as u64;
        self.unsynced = false;
        Ok([closed.record, next_header])
    }
}
