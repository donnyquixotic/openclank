//! The tail repair protocol.
//!
//! Removing a torn tail is the one destructive thing the store does, so each
//! step leaves evidence: a marker is published before the file changes, and a
//! second crash is replayed by inspecting the file against that marker, so a
//! finished repair is never truncated again.

use std::borrow::Cow;
use std::io;

use serde::{Deserialize, Serialize};

use super::durable::{encode_line, remove_if_present, write_durably};
use super::reader::{OpenError, sync_segment};
use super::segments::Segment;
use super::{Effects, Layout, Record, RecordBody, Repair, Seq};
use crate::redact::Redactor;

/// How much of a dropped tail the `repair` record quotes, in characters.
const DROPPED_PREFIX_CHARS: usize = 200;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Marker {
    segment: u32,
    pub(super) offset: u64,
    dropped_bytes: u64,
    dropped_prefix: String,
    pub(super) expected_seq: Seq,
    #[serde(default)]
    redacted: bool,
}

/// What a marker left by a crash asks of the session.
pub(super) enum PendingRepair {
    /// No marker: nothing was left half repaired.
    Clean,
    /// The `repair` record is in the file; only the marker remains.
    Finished(Marker),
    /// The file still has to be cut at the marker's offset.
    Unfinished(Marker),
}

impl Marker {
    fn matches(&self, record: &Record) -> bool {
        matches!(
            &record.body,
            RecordBody::Repair(repair)
                if record.seq == self.expected_seq
                    && repair.dropped_bytes == self.dropped_bytes
                    && repair.dropped_prefix == self.dropped_prefix
        )
    }

    /// Cuts the file and records the cut; every step before the `repair`
    /// record is synced is safe to repeat.
    pub(super) fn apply(
        &self,
        effects: &dyn Effects,
        layout: &Layout,
    ) -> Result<Repaired, OpenError> {
        let record = Record {
            seq: self.expected_seq,
            at: effects.now(),
            body: RecordBody::Repair(Repair {
                dropped_bytes: self.dropped_bytes,
                dropped_prefix: self.dropped_prefix.clone(),
            }),
            redacted: self.redacted,
        };
        let line = encode_line(&record).map_err(|error| OpenError::Io(error.into()))?;
        let mut file = effects.open_append(&layout.segment(self.segment))?;
        file.truncate(self.offset)?;
        file.sync_data()?;
        file.write_all(line.as_bytes())?;
        let segment_bytes = self.offset + line.len() as u64;
        if file.size()? != segment_bytes {
            return Err(OpenError::Io(io::ErrorKind::WriteZero.into()));
        }
        file.sync_data()?;
        drop(file);
        effects.remove(&layout.repair_marker())?;
        effects.sync_dir(layout.dir())?;
        Ok(Repaired {
            record,
            segment_bytes,
        })
    }
}

/// A finished repair.
pub(super) struct Repaired {
    pub(super) record: Record,
    pub(super) segment_bytes: u64,
}

/// The repair marker's contents refused for `reason`.
pub(super) fn marker_corrupt(reason: impl Into<String>) -> OpenError {
    OpenError::Corrupt {
        file: Layout::REPAIR_MARKER.to_owned(),
        line: None,
        reason: reason.into(),
    }
}

fn is_missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// Reads what a marker asks for, changing nothing, because the session it
/// belongs to has not been validated yet.
pub(super) fn inspect_marker(
    effects: &dyn Effects,
    layout: &Layout,
    last: Option<&Segment>,
) -> Result<PendingRepair, OpenError> {
    let bytes = match effects.read(&layout.repair_marker()) {
        Ok(bytes) => bytes,
        Err(error) if is_missing(&error) => return Ok(PendingRepair::Clean),
        Err(error) => return Err(error.into()),
    };
    let marker: Marker =
        serde_json::from_slice(&bytes).map_err(|error| marker_corrupt(error.to_string()))?;
    let segment = last
        .filter(|segment| segment.number == marker.segment)
        .ok_or_else(|| marker_corrupt("the segment it names is not the last one"))?;
    let tail = usize::try_from(marker.offset)
        .ok()
        .and_then(|offset| segment.bytes.get(offset..))
        .ok_or_else(|| marker_corrupt("its offset is beyond the end of the segment"))?;
    match tail.strip_suffix(b"\n") {
        Some(line) if serde_json::from_slice(line).is_ok_and(|r| marker.matches(&r)) => {
            Ok(PendingRepair::Finished(marker))
        }
        // A marker only ever precedes a torn tail or a torn `repair`, and
        // cutting a complete line would destroy a record.
        _ if tail.contains(&b'\n') => Err(marker_corrupt("a complete line follows its offset")),
        _ => Ok(PendingRepair::Unfinished(marker)),
    }
}

/// Deletes the marker of a repair whose record is already in the file. The
/// record may be there only in the page cache, and the marker is the only
/// evidence of the repair until the record is durable.
pub(super) fn finish_marker(
    effects: &dyn Effects,
    layout: &Layout,
    marker: &Marker,
) -> Result<(), OpenError> {
    sync_segment(effects, layout, marker.segment)?;
    effects.remove(&layout.repair_marker())?;
    effects.sync_dir(layout.dir())?;
    Ok(())
}

/// Deletes a marker that was never published.
pub(super) fn remove_marker_tmp(effects: &dyn Effects, layout: &Layout) -> Result<(), OpenError> {
    Ok(remove_if_present(effects, &layout.repair_marker_tmp())?)
}

/// Removes the torn tail of `segment` from `offset` on.
pub(super) fn repair_tail(
    effects: &dyn Effects,
    layout: &Layout,
    redactor: &Redactor,
    segment: u32,
    offset: u64,
    tail: &[u8],
    expected_seq: Seq,
) -> Result<Repaired, OpenError> {
    let text = String::from_utf8_lossy(tail);
    let quoted = redactor.redact(&text);
    let marker = Marker {
        segment,
        offset,
        dropped_bytes: tail.len() as u64,
        dropped_prefix: quoted.chars().take(DROPPED_PREFIX_CHARS).collect(),
        expected_seq,
        redacted: matches!(quoted, Cow::Owned(_)),
    };
    let bytes = serde_json::to_vec(&marker).map_err(|error| OpenError::Io(error.into()))?;
    let tmp = layout.repair_marker_tmp();
    write_durably(effects, &tmp, &bytes)?;
    effects.rename(&tmp, &layout.repair_marker())?;
    effects.sync_dir(layout.dir())?;
    marker.apply(effects, layout)
}
