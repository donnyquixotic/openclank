//! Opening a session: everything between the files and a usable writer.
//!
//! The order is the contract. The schema of every segment is checked before
//! anything changes, the files are then validated without touching them, and
//! only a session that is whole except for an interrupted rotation or a torn
//! tail is completed. Anything else is refused and left exactly as found.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use serde::Deserialize;

use super::repair::{repair_tail, replay_marker};
use super::writer::{ResumedWriter, encode_line, publish_segment, take_lock};
use super::{
    Effects, Header, Layout, Record, RecordBody, SCHEMA, Seq, ToolOutcome, WriteError, Writer,
    fields,
};
use crate::redact::Redactor;

/// Why a session could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// Another process holds the session.
    #[error("session in use by {owner}")]
    InUse {
        /// What the holder recorded about itself.
        owner: String,
    },
    /// The directory holds no session.
    #[error("no session here")]
    NoSession,
    /// A newer build wrote this session; nothing was changed.
    #[error("created by a newer oclank: {file} has schema {schema}, this build reads {SCHEMA}")]
    NewerSchema {
        /// The file that says so.
        file: String,
        /// The schema it carries.
        schema: u32,
    },
    /// The session is damaged beyond what repair may touch; nothing was
    /// truncated or deleted.
    #[error("corrupt session: {file}{}: {reason}", line.map_or_else(String::new, |l| format!(" line {l}")))]
    Corrupt {
        /// The file at fault.
        file: String,
        /// The line at fault, counted from 1.
        line: Option<usize>,
        /// What is wrong.
        reason: String,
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
    /// Every record in order, a repair's own record included.
    pub records: Vec<Record>,
    /// Whether a torn tail was removed.
    pub repaired: bool,
    /// The writer, positioned after the last record.
    pub writer: Writer,
}

#[derive(Debug)]
struct Segment {
    number: u32,
    bytes: Vec<u8>,
}

impl Segment {
    fn name(&self) -> String {
        Layout::segment_name(self.number)
    }

    fn corrupt(&self, line: usize, reason: impl Into<String>) -> OpenError {
        OpenError::Corrupt {
            file: self.name(),
            line: Some(line),
            reason: reason.into(),
        }
    }
}

/// The parts of a header line and of a closing record a schema check needs.
/// Anything newer than this build can only be trusted this far.
#[derive(Deserialize)]
struct SchemaProbe {
    schema: Option<u32>,
    next_header: Option<Box<Self>>,
}

fn refuse_if_newer(file: &str, line: &[u8]) -> Result<(), OpenError> {
    let Ok(probe) = serde_json::from_slice::<SchemaProbe>(line) else {
        return Ok(());
    };
    let nested = probe.next_header.and_then(|header| header.schema);
    match probe.schema.into_iter().chain(nested).max() {
        Some(schema) if schema > SCHEMA => Err(OpenError::NewerSchema {
            file: file.to_owned(),
            schema,
        }),
        _ => Ok(()),
    }
}

/// Checks a segment's header line and its last complete line.
fn check_schema(file: &str, bytes: &[u8]) -> Result<(), OpenError> {
    let mut lines = bytes.split_inclusive(|byte| *byte == b'\n');
    refuse_if_newer(file, lines.next().unwrap_or_default())?;
    match lines.rfind(|line| line.ends_with(b"\n")) {
        Some(last) => refuse_if_newer(file, last),
        None => Ok(()),
    }
}

/// Reads the segments in number order, checking every schema on the way.
fn load_segments(effects: &dyn Effects, layout: &Layout) -> Result<Vec<Segment>, OpenError> {
    let names = match effects.list(layout.dir()) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(OpenError::NoSession),
        Err(error) => return Err(error.into()),
    };
    let mut segments = Vec::new();
    for name in &names {
        let Some(name) = name.to_str() else { continue };
        let Some((number, temporary)) = Layout::parse_segment_name(name) else {
            continue;
        };
        let bytes = effects.read(&layout.dir().join(name))?;
        check_schema(name, &bytes)?;
        if !temporary {
            segments.push(Segment { number, bytes });
        }
    }
    segments.sort_by_key(|segment| segment.number);
    Ok(segments)
}

/// The torn final bytes of the last segment.
struct Torn {
    offset: usize,
}

/// A walk over the segments that checks everything the format promises.
#[derive(Default)]
struct Validated {
    records: Vec<Record>,
    /// The header the next segment must carry, once a segment closed.
    expected_header: Option<Box<Record>>,
}

impl Validated {
    fn next_seq(&self) -> Seq {
        Seq(self.records.last().map_or(1, |record| record.seq.0 + 1))
    }

    fn check_header(&self, segment: &Segment, record: &Record) -> Result<(), OpenError> {
        let RecordBody::Header(header) = &record.body else {
            return Err(segment.corrupt(1, "the first line is not a header"));
        };
        if header.segment != segment.number || header.first_seq != record.seq {
            return Err(segment.corrupt(1, "the header does not describe this segment"));
        }
        match &self.expected_header {
            Some(expected) if expected.as_ref() != record => {
                Err(segment.corrupt(1, "the header differs from the closing record's"))
            }
            None if segment.number > 1 => {
                Err(segment.corrupt(1, "the previous segment was not closed"))
            }
            _ => Ok(()),
        }
    }

    fn check_record(
        &mut self,
        segment: &Segment,
        line: usize,
        record: Record,
    ) -> Result<(), OpenError> {
        if record.seq != self.next_seq() {
            return Err(segment.corrupt(line, "seq is not continuous"));
        }
        if self.expected_header.is_some() && line > 1 {
            return Err(segment.corrupt(line, "a record follows the closing record"));
        }
        if line == 1 {
            self.check_header(segment, &record)?;
            self.expected_header = None;
        } else if matches!(record.body, RecordBody::Header(_)) {
            return Err(segment.corrupt(line, "a header inside a segment"));
        }
        if let RecordBody::SegmentClosed(closed) = &record.body {
            if closed.next != Layout::segment_name(segment.number + 1) {
                return Err(segment.corrupt(line, "the closing record names another successor"));
            }
            if !matches!(closed.next_header.body, RecordBody::Header(_))
                || closed.next_header.seq != Seq(record.seq.0 + 1)
            {
                return Err(segment.corrupt(line, "the closing record carries no valid header"));
            }
            self.expected_header = Some(closed.next_header.clone());
        }
        self.records.push(record);
        Ok(())
    }

    /// Validates a segment, and reports a torn tail if `last` allows one.
    fn read(&mut self, segment: &Segment, last: bool) -> Result<Option<Torn>, OpenError> {
        let mut offset = 0;
        for (index, line) in segment.bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            let Some(complete) = line.strip_suffix(b"\n") else {
                return if last {
                    Ok(Some(Torn { offset }))
                } else {
                    Err(segment.corrupt(index + 1, "a torn line before the last segment"))
                };
            };
            let record = serde_json::from_slice(complete)
                .map_err(|error| segment.corrupt(index + 1, error.to_string()))?;
            self.check_record(segment, index + 1, record)?;
            offset += line.len();
        }
        Ok(None)
    }
}

fn check_numbers(segments: &[Segment]) -> Result<(), OpenError> {
    for (index, segment) in segments.iter().enumerate() {
        if u32::try_from(index + 1).ok() != Some(segment.number) {
            return Err(segment.corrupt(1, "a segment before this one is missing"));
        }
    }
    Ok(())
}

fn capture_keys(outcome: &ToolOutcome) -> [String; 2] {
    let op = outcome.op.0;
    [format!("{op}-stdout"), format!("{op}-stderr")]
}

/// Deletes payload files no record references, which a crash left behind.
fn collect_garbage(
    effects: &dyn Effects,
    layout: &Layout,
    records: &[Record],
) -> Result<(), OpenError> {
    let mut referenced = BTreeSet::new();
    for record in records {
        for reference in fields::payload_references(&record.body) {
            referenced.insert(reference.payload.as_str().to_owned());
        }
        if let RecordBody::ToolOutcome(outcome) = &record.body
            && outcome.capture.is_some()
        {
            referenced.extend(capture_keys(outcome));
        }
    }
    let payloads = layout.payloads();
    let names = match effects.list(&payloads) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for name in names {
        if !name.to_str().is_some_and(|key| referenced.contains(key)) {
            effects.remove(&payloads.join(name))?;
        }
    }
    effects.sync_dir(&payloads)?;
    Ok(())
}

fn remove_stale_segment_tmp(
    effects: &dyn Effects,
    layout: &Layout,
    last: u32,
) -> Result<(), OpenError> {
    match effects.remove(&layout.segment_tmp(last + 1)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// What validation found the session needs before it can continue.
struct Completion {
    /// The header of a segment the rotation never finished.
    successor: Option<Box<Record>>,
    torn: Option<Torn>,
}

/// Validates every segment without changing anything.
fn validate(segments: &mut Vec<Segment>) -> Result<(Validated, Completion), OpenError> {
    check_numbers(segments)?;
    let last_is_broken = segments.len() > 1
        && segments
            .last()
            .is_some_and(|segment| !segment.bytes.contains(&b'\n'));
    let broken = last_is_broken.then(|| segments.pop()).flatten();

    let mut validated = Validated::default();
    let mut torn = None;
    let count = segments.len();
    for (index, segment) in segments.iter().enumerate() {
        torn = validated.read(segment, index + 1 == count)?;
    }
    if let Some(broken) = broken
        && validated.expected_header.is_none()
    {
        return Err(broken.corrupt(1, "a torn header without a closing record"));
    }
    if validated.records.is_empty() {
        return Err(OpenError::NoSession);
    }
    let successor = validated.expected_header.take();
    Ok((validated, Completion { successor, torn }))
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
        other => OpenError::Write(other),
    })?;
    // The first pass is the schema check, before anything can change.
    load_segments(effects.as_ref(), &layout)?;
    let replayed = replay_marker(effects.as_ref(), &layout)?;
    let mut segments = load_segments(effects.as_ref(), &layout)?;
    let (mut validated, completion) = validate(&mut segments)?;

    let mut number = segments.last().map_or(1, |segment| segment.number);
    let mut segment_bytes = segments.last().map_or(0, |segment| segment.bytes.len()) as u64;
    if let Some(header) = completion.successor {
        number += 1;
        let line = encode_line(&header).map_err(|error| OpenError::Io(error.into()))?;
        publish_segment(effects.as_ref(), &layout, number, &line)?;
        segment_bytes = line.len() as u64;
        validated.records.push(*header);
    }
    remove_stale_segment_tmp(effects.as_ref(), &layout, number)?;

    let repaired = completion.torn.is_some();
    if let Some(Torn { offset }) = completion.torn {
        let Some(segment) = segments.last() else {
            return Err(OpenError::NoSession);
        };
        let repaired = repair_tail(
            effects.as_ref(),
            &layout,
            &redactor,
            segment.number,
            offset as u64,
            &segment.bytes[offset..],
            validated.next_seq(),
        )?;
        segment_bytes = repaired.segment_bytes;
        validated.records.push(repaired.record);
    }
    collect_garbage(effects.as_ref(), &layout, &validated.records)?;
    // What a file's presence shows says nothing about what is durable: an
    // earlier attempt may have failed the sync after completing a rotation or
    // deleting a repair marker, and a marker that came back after later
    // records were written would read as corruption.
    effects.sync_dir(layout.dir())?;

    let header = current_header(&validated.records).ok_or(OpenError::NoSession)?;
    let upgrade = header.schema < SCHEMA;
    let next_seq = validated.next_seq();
    let mut writer = Writer::resume(ResumedWriter {
        effects,
        redactor,
        layout,
        lock,
        header,
        next_seq,
        segment_bytes,
    })?;
    if upgrade {
        writer.rotate()?;
    }
    Ok(Opened {
        records: validated.records,
        repaired: repaired || replayed,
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
