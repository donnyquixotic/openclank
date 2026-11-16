//! Opening a session: everything between the files and a usable writer.
//!
//! The order is the contract. The schema of every segment is checked before
//! anything changes, the files are then validated without touching them, and
//! only a session that is whole except for an interrupted rotation or a torn
//! tail is completed. Anything else is refused and left exactly as found.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use super::durable::{
    create_dir_durably, encode_line, publish_segment, remove_if_present, take_lock,
};
use super::repair::{
    PendingRepair, finish_marker, inspect_marker, marker_corrupt, remove_marker_tmp, repair_tail,
};
use super::segments::{Completion, Segment, Torn, Validated, load_segments, validate};
use super::writer::ResumedWriter;
use super::{
    Effects, Header, Layout, Op, PayloadKey, ReadIdentityErrorKind, Record, RecordBody, SCHEMA,
    SessionId, WriteError, Writer, fields, read_identity,
};
use crate::redact::Redactor;

/// Why a session could not be opened.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// Another process holds the session.
    #[error("session in use by {owner}")]
    InUse { owner: String },
    /// The directory holds no session.
    #[error("no session here")]
    NoSession,
    /// A newer build wrote this session; nothing was changed.
    #[error("created by a newer oclank: {file} has schema {schema}, this build reads {SCHEMA}")]
    NewerSchema { file: String, schema: u64 },
    /// The session is damaged beyond what repair may touch; nothing was
    /// changed.
    #[error("corrupt session: {file}{}: {reason}", line.map_or_else(String::new, |l| format!(" line {l}")))]
    Corrupt {
        file: String,
        /// Counted from 1.
        line: Option<usize>,
        reason: String,
    },
    /// Read evidence has no unambiguous opening identity; nothing was changed.
    #[error("corrupt session {session}: read operation {} is inconsistent ({kind})", op.0)]
    InconsistentRead {
        session: SessionId,
        op: Op,
        kind: ReadIdentityErrorKind,
    },
    /// Internal query provenance is contradictory; nothing was changed.
    #[error("corrupt session {session}: internal Git checks for {} are inconsistent ({kind})", parent.0)]
    InconsistentGitQuery {
        session: SessionId,
        parent: Op,
        kind: super::GitQueryIdentityError,
    },
    /// A system call failed.
    #[error("opening the session: {0}")]
    Io(#[from] io::Error),
    /// The session opened, but appending to it failed.
    #[error(transparent)]
    Write(#[from] WriteError),
}

/// A session ready to continue.
pub struct Opened {
    /// Every record in order, all durable, including repair and schema-rotation records.
    pub records: Vec<Record>,
    /// Whether a torn tail was removed.
    pub repaired: bool,
    /// The writer, positioned after the last record.
    pub writer: Writer,
}

/// Deletes payload files of the kinds this build writes that no record
/// references, which a crash left behind; a payload of another kind is kept.
fn collect_garbage(
    effects: &dyn Effects,
    layout: &Layout,
    records: &[Record],
) -> Result<(), OpenError> {
    let mut referenced = BTreeSet::new();
    for record in records {
        for reference in fields::payload_references(&record.body) {
            referenced.insert(Cow::Borrowed(reference.payload.as_str()));
        }
        // An intent owns the undo baseline published under its seq; one
        // whose intent never became durable belongs to nothing.
        if let RecordBody::ToolIntent(_) = &record.body {
            referenced.insert(Cow::Owned(PayloadKey::baseline(record.seq).into()));
        }
        if let RecordBody::ToolOutcome(outcome) = &record.body
            && let Some(capture) = outcome.capture
        {
            for (name, stream) in [("stdout", capture.stdout), ("stderr", capture.stderr)] {
                if stream.bytes_retained > 0 {
                    referenced.insert(Cow::Owned(format!("{}-{name}", outcome.op.0)));
                }
            }
        }
    }
    let payloads = layout.payloads();
    let names = match effects.list(&payloads) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for name in names {
        // A name that is not text is no payload key of any build.
        let kept = name
            .to_str()
            .is_some_and(|key| referenced.contains(key) || of_a_newer_kind(key));
        if !kept {
            effects.remove(&payloads.join(&name))?;
        }
    }
    effects.sync_dir(&payloads)?;
    Ok(())
}

/// The kinds of payload this build writes and knows the references of.
const KNOWN_KINDS: [&str; 9] = [
    "args",
    "attachment",
    "block",
    "findings",
    "preimage",
    "result",
    "stderr",
    "stdout",
    "summary",
];

/// Whether `name` is a payload of a kind this build does not write, which
/// a newer build wrote and knows the references of, so it is kept.
fn of_a_newer_kind(name: &str) -> bool {
    PayloadKey::try_from(name.to_owned()).is_ok_and(|key| !KNOWN_KINDS.contains(&key.kind()))
}

fn remove_stale_segment_tmp(
    effects: &dyn Effects,
    layout: &Layout,
    last: u32,
) -> Result<(), OpenError> {
    Ok(remove_if_present(effects, &layout.segment_tmp(last + 1))?)
}

/// Makes a segment's bytes durable. Whatever a reader saw may be only in the
/// page cache, left by a writer that failed or died before its sync.
pub(super) fn sync_segment(
    effects: &dyn Effects,
    layout: &Layout,
    number: u32,
) -> Result<(), OpenError> {
    effects.open_append(&layout.segment(number))?.sync_data()?;
    Ok(())
}

/// Removes what a pending repair will cut, so that validation judges the
/// session as it will be.
fn drop_pending_tail(segments: &mut [Segment], pending: &PendingRepair) {
    if let (PendingRepair::Unfinished(marker), Some(last)) = (pending, segments.last_mut()) {
        last.bytes
            .truncate(usize::try_from(marker.offset).unwrap_or(usize::MAX));
    }
}

/// Holds a pending repair to the session validation found.
fn check_pending(
    pending: &PendingRepair,
    validated: &Validated,
    completion: &Completion,
) -> Result<(), OpenError> {
    let PendingRepair::Unfinished(marker) = pending else {
        return Ok(());
    };
    if completion.torn.is_some() {
        return Err(marker_corrupt("its offset is inside a line"));
    }
    if completion.successor.is_some() {
        return Err(marker_corrupt("its offset follows a closing record"));
    }
    if validated.next_seq() != marker.expected_seq {
        return Err(marker_corrupt("its seq does not follow the last record"));
    }
    Ok(())
}

/// Performs what validation found to be needed, the only part of opening
/// that changes the directory, and returns the open segment's length.
fn complete(
    effects: &dyn Effects,
    layout: &Layout,
    redactor: &Redactor,
    segments: &[Segment],
    pending: &PendingRepair,
    validated: &mut Validated,
    completion: Completion,
) -> Result<u64, OpenError> {
    let last = segments.last().ok_or(OpenError::NoSession)?;
    let mut segment = last.number;
    let mut segment_bytes = last.bytes.len() as u64;
    remove_marker_tmp(effects, layout)?;
    match pending {
        PendingRepair::Clean => {}
        PendingRepair::Finished(marker) => finish_marker(effects, layout, marker)?,
        PendingRepair::Unfinished(marker) => {
            // The marker may exist only until a crash, if the attempt that
            // renamed it failed the sync that followed.
            effects.sync_dir(layout.dir())?;
            let repaired = marker.apply(effects, layout)?;
            segment_bytes = repaired.segment_bytes;
            validated.records.push(repaired.record);
        }
    }
    if let Some(header) = completion.successor {
        // A closing record that a crash could still lose would orphan the
        // segment this makes.
        sync_segment(effects, layout, last.number)?;
        let line = encode_line(&header).map_err(|error| OpenError::Io(error.into()))?;
        segment += 1;
        publish_segment(effects, layout, segment, &line)?;
        segment_bytes = line.len() as u64;
        validated.records.push(*header);
    }
    remove_stale_segment_tmp(effects, layout, segment)?;
    if let Some(Torn { offset }) = completion.torn {
        let repaired = repair_tail(
            effects,
            layout,
            redactor,
            last.number,
            offset as u64,
            &last.bytes[offset..],
            validated.next_seq(),
        )?;
        segment_bytes = repaired.segment_bytes;
        validated.records.push(repaired.record);
    }
    // A damaged payload directory degrades to markers on replay, and must
    // not take the next spill down with it.
    create_dir_durably(effects, &layout.payloads())?;
    collect_garbage(effects, layout, &validated.records)?;
    sync_segment(effects, layout, segment)?;
    // What a file's presence shows says nothing about what is durable: an
    // earlier attempt may have failed the sync after completing a rotation or
    // deleting a repair marker, and a marker that came back after later
    // records were written would read as corruption.
    effects.sync_dir(layout.dir())?;
    Ok(segment_bytes)
}

/// Opens the session in `layout`, finishing any interrupted rotation or tail
/// repair, and hands back its records and a writer.
///
/// # Errors
///
/// Returns [`OpenError`]; for a held lock, a newer schema or corruption,
/// nothing in the directory has changed beyond the lock's own contents.
pub fn open(
    effects: Arc<dyn Effects>,
    redactor: Arc<Redactor>,
    layout: Layout,
) -> Result<Opened, OpenError> {
    let now = effects.now();
    let lock = take_lock(effects.as_ref(), &layout, &now).map_err(|error| match error {
        WriteError::InUse { owner } => OpenError::InUse { owner },
        WriteError::Create(error) if error.kind() == io::ErrorKind::NotFound => {
            OpenError::NoSession
        }
        other => OpenError::Write(other),
    })?;
    let mut segments = load_segments(effects.as_ref(), &layout)?;
    let pending = inspect_marker(effects.as_ref(), &layout, segments.last())?;
    drop_pending_tail(&mut segments, &pending);
    let (mut validated, completion) = validate(&mut segments)?;
    check_pending(&pending, &validated, &completion)?;
    super::git_identity::validate_chain(&validated.records)?;
    read_identity::validate(&validated.records)?;
    super::git_query::validate(
        &validated.records,
        &super::Payloads::new(effects.as_ref(), &layout),
    )?;

    let repaired = completion.torn.is_some() || !matches!(pending, PendingRepair::Clean);
    let segment_bytes = complete(
        effects.as_ref(),
        &layout,
        &redactor,
        &segments,
        &pending,
        &mut validated,
        completion,
    )?;

    let header = current_header(&validated.records).ok_or(OpenError::NoSession)?;
    let upgrade = header.schema < SCHEMA;
    let next_seq = validated.next_seq();
    let mut writer = Writer::resume(
        ResumedWriter {
            effects,
            redactor,
            layout,
            lock,
            header,
            next_seq,
            segment_bytes,
        },
        &validated.records,
    )?;
    if upgrade {
        validated.records.extend(writer.rotate_records()?);
    }
    Ok(Opened {
        records: validated.records,
        repaired,
        writer,
    })
}

fn current_header(records: &[Record]) -> Option<Header> {
    records.iter().rev().find_map(|record| match &record.body {
        RecordBody::Header(header) => Some(header.clone()),
        _ => None,
    })
}

#[cfg(test)]
mod tests;
