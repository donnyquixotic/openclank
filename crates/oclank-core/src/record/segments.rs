//! Reading segments and checking everything the format promises, without
//! changing anything.

use std::io;

use serde_json::Value;

use super::reader::OpenError;
use super::{Effects, Layout, Record, RecordBody, SCHEMA, SegmentClosed, Seq, SessionId};

#[derive(Debug)]
pub(super) struct Segment {
    pub(super) number: u32,
    pub(super) bytes: Vec<u8>,
}

impl Segment {
    pub(super) fn name(&self) -> String {
        Layout::segment_name(self.number)
    }

    pub(super) fn corrupt(&self, line: usize, reason: impl Into<String>) -> OpenError {
        OpenError::Corrupt {
            file: self.name(),
            line: Some(line),
            reason: reason.into(),
        }
    }
}

/// Refuses a line that names a newer schema. A newer build's line may carry
/// anything else, so only the two values that matter are looked at; a line
/// that is not JSON at all is for validation to judge.
fn refuse_if_newer(file: &str, line: &[u8]) -> Result<(), OpenError> {
    let Ok(line) = serde_json::from_slice::<Value>(line) else {
        return Ok(());
    };
    let schema_of = |value: &Value| value.get("schema").and_then(Value::as_u64);
    let nested = line.get("next_header").and_then(schema_of);
    match schema_of(&line).into_iter().chain(nested).max() {
        Some(schema) if schema > u64::from(SCHEMA) => Err(OpenError::NewerSchema {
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
pub(super) fn load_segments(
    effects: &dyn Effects,
    layout: &Layout,
) -> Result<Vec<Segment>, OpenError> {
    let names = match effects.list(layout.dir()) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(OpenError::NoSession),
        Err(error) => return Err(error.into()),
    };
    let mut segments = Vec::new();
    let mut stray = None;
    for name in &names {
        let Some(name) = name.to_str() else { continue };
        let Some((number, temporary)) = Layout::parse_segment_name(name) else {
            continue;
        };
        let bytes = effects.read(&layout.dir().join(name))?;
        check_schema(name, &bytes)?;
        if name.strip_suffix(".tmp").unwrap_or(name) != Layout::segment_name(number) {
            stray = Some(name.to_owned());
        } else if !temporary {
            segments.push(Segment { number, bytes });
        }
    }
    // Reported only now, so that a newer schema anywhere is what gets named.
    // Recovery works on canonical names and would write past this file.
    if let Some(file) = stray {
        return Err(OpenError::Corrupt {
            file,
            line: None,
            reason: "not a canonical segment name".to_owned(),
        });
    }
    segments.sort_by_key(|segment| segment.number);
    Ok(segments)
}

/// The torn final bytes of the last segment.
pub(super) struct Torn {
    pub(super) offset: usize,
}

/// A walk over the segments that checks everything the format promises.
#[derive(Default)]
pub(super) struct Validated {
    pub(super) records: Vec<Record>,
    /// The header the next segment must carry, once a segment closed.
    expected_header: Option<Box<Record>>,
    session: Option<SessionId>,
}

impl Validated {
    pub(super) fn next_seq(&self) -> Seq {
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
        if let RecordBody::Header(header) = &record.body {
            self.session = Some(header.session);
        }
        if let RecordBody::SegmentClosed(closed) = &record.body {
            if !self.is_valid_successor(segment, record.seq, closed) {
                return Err(segment.corrupt(line, "the closing record's header is not valid"));
            }
            self.expected_header = Some(closed.next_header.clone());
        }
        self.records.push(record);
        Ok(())
    }

    /// Whether a closing record describes the segment that follows it. This
    /// header may be published as that segment, so it is held to everything
    /// an existing successor is.
    fn is_valid_successor(&self, segment: &Segment, seq: Seq, closed: &SegmentClosed) -> bool {
        let first_seq = Seq(seq.0 + 1);
        let next = segment.number + 1;
        let RecordBody::Header(header) = &closed.next_header.body else {
            return false;
        };
        closed.next == Layout::segment_name(next)
            && closed.next_header.seq == first_seq
            && header.first_seq == first_seq
            && header.segment == next
            && header.previous.as_deref() == Some(segment.name().as_str())
            && self.session == Some(header.session)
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

/// What validation found the session needs before it can continue.
pub(super) struct Completion {
    /// The header of a segment the rotation never finished.
    pub(super) successor: Option<Box<Record>>,
    pub(super) torn: Option<Torn>,
}

/// Validates every segment without changing anything.
pub(super) fn validate(segments: &mut Vec<Segment>) -> Result<(Validated, Completion), OpenError> {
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
    let last = segments.last().ok_or(OpenError::NoSession)?;
    if validated.records.is_empty() {
        return Err(OpenError::NoSession);
    }
    if let Some(broken) = broken
        && validated.expected_header.is_none()
    {
        return Err(broken.corrupt(1, "a torn header without a closing record"));
    }
    if torn.is_some() && validated.expected_header.is_some() {
        let line = last.bytes.split(|byte| *byte == b'\n').count();
        return Err(last.corrupt(line, "bytes after the closing record"));
    }
    let successor = validated.expected_header.take();
    Ok((validated, Completion { successor, torn }))
}
