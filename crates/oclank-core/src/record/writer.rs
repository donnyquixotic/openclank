//! The one writer of a session's records.
//!
//! Every record goes through [`Writer::append`], which redacts presentation
//! text, refuses a credential in executable text, moves large fields to
//! payload files, and returns once the record is as durable as its class
//! requires. Any failure while writing damages the writer for good, because
//! the tail may be torn: it appends nothing further, and the next opener
//! repairs the file.

use std::borrow::Cow;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::fields::{self, Slot};
use super::replay::Payloads;
use super::{
    ConfigSource, ContentHash, Effects, Header, Layout, LockAttempt, LockGuard, MAX_INLINE_BYTES,
    MAX_LINE_BYTES, ParentRef, PayloadKey, PayloadRef, Policy, Record, RecordBody, SCHEMA,
    SegmentClosed, Seq, SessionId, StoreFile,
};
use crate::redact::Redactor;

/// The longest header line, leaving room for the closing record that
/// carries it whole.
const MAX_HEADER_BYTES: usize = MAX_LINE_BYTES / 2;

/// Why a record was not written.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The writer failed earlier, or just now, and appends nothing further.
    #[error("session record damaged: {0}")]
    Damaged(String),
    /// Executable text carried a credential; nothing was written.
    #[error("a credential in executable text refused this record")]
    CredentialInExecutable,
    /// Another process holds the session.
    #[error("session in use by {owner}")]
    InUse {
        /// What the holder recorded about itself.
        owner: String,
    },
    /// The directory already holds a session, which creation must not touch.
    #[error("the session already exists")]
    Exists,
    /// The session could not be created.
    #[error("creating the session: {0}")]
    Create(#[source] io::Error),
}

/// What creating a session needs to know.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug)]
pub struct NewSession {
    pub id: SessionId,
    pub repository: String,
    pub worktree: String,
    pub branch: Option<String>,
    /// Set for a child session.
    pub parent: Option<ParentRef>,
}

/// A record that was written.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Appended {
    pub seq: Seq,
    /// As written, so headless output is byte-identical; without its newline.
    pub line: String,
    /// The line as a reader will parse it, with spilled fields as references.
    pub record: Record,
}

/// What the reader hands over once a session is safe to append to.
pub(super) struct ResumedWriter {
    pub(super) effects: Arc<dyn Effects>,
    pub(super) redactor: Arc<Redactor>,
    pub(super) layout: Layout,
    pub(super) lock: LockGuard,
    pub(super) header: Header,
    pub(super) next_seq: Seq,
    pub(super) segment_bytes: u64,
}

/// The session's writer, owning the lock and the open segment.
pub struct Writer {
    effects: Arc<dyn Effects>,
    redactor: Arc<Redactor>,
    layout: Layout,
    file: Box<dyn StoreFile>,
    header: Header,
    next_seq: Seq,
    segment_bytes: u64,
    unsynced: bool,
    damage: Option<String>,
    _lock: LockGuard,
}

fn io_damage(what: &str, error: &io::Error) -> String {
    format!("{what}: {error}")
}

impl Writer {
    /// Creates the session directory and its first segment.
    ///
    /// The first segment appears under its name only with a complete, synced
    /// header, so a crash here leaves no session rather than a broken one.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::InUse`] when the lock is held,
    /// [`WriteError::Exists`] when a segment is already there, and
    /// [`WriteError::Create`] for a failed system call.
    pub fn create(
        effects: Arc<dyn Effects>,
        redactor: Arc<Redactor>,
        layout: Layout,
        session: NewSession,
    ) -> Result<Self, WriteError> {
        let created_at = effects.now();
        create_dir_durably(effects.as_ref(), &layout.payloads()).map_err(WriteError::Create)?;
        let lock = take_lock(effects.as_ref(), &layout, &created_at)?;
        refuse_existing(effects.as_ref(), &layout)?;
        let header = Header {
            schema: SCHEMA,
            session: session.id,
            segment: 1,
            previous: None,
            first_seq: Seq(1),
            created_at: created_at.clone(),
            oclank: crate::VERSION.to_owned(),
            repository: session.repository,
            worktree: session.worktree,
            branch: session.branch,
            parent: session.parent,
            title: None,
        };
        let line = encode_line(&Record {
            seq: header.first_seq,
            at: created_at,
            body: RecordBody::Header(header.clone()),
            redacted: false,
        })
        .map_err(|error| WriteError::Create(error.into()))?;
        if line.len() > MAX_HEADER_BYTES {
            let error = io::Error::new(io::ErrorKind::InvalidInput, "the header is too large");
            return Err(WriteError::Create(error));
        }
        publish_segment(effects.as_ref(), &layout, 1, &line).map_err(WriteError::Create)?;
        if let Some(sessions) = containing_dir(layout.dir()) {
            effects.sync_dir(sessions).map_err(WriteError::Create)?;
        }
        let file = effects
            .open_append(&layout.segment(1))
            .map_err(WriteError::Create)?;
        Ok(Self {
            effects,
            redactor,
            layout,
            file,
            header,
            next_seq: Seq(2),
            segment_bytes: line.len() as u64,
            unsynced: false,
            damage: None,
            _lock: lock,
        })
    }

    /// Continues a session the reader has validated and repaired.
    pub(super) fn resume(parts: ResumedWriter) -> io::Result<Self> {
        let file = parts
            .effects
            .open_append(&parts.layout.segment(parts.header.segment))?;
        Ok(Self {
            effects: parts.effects,
            redactor: parts.redactor,
            layout: parts.layout,
            file,
            header: parts.header,
            next_seq: parts.next_seq,
            segment_bytes: parts.segment_bytes,
            unsynced: false,
            damage: None,
            _lock: parts.lock,
        })
    }

    /// The position the next record will take, which keys its payloads.
    #[must_use]
    pub const fn next_seq(&self) -> Seq {
        self.next_seq
    }

    /// The session this writer appends to.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.header.session
    }

    /// The redactor every presentation field passes through.
    pub(crate) const fn redactor(&self) -> &Arc<Redactor> {
        &self.redactor
    }

    /// Reads this session's payloads, so what was written can be folded.
    #[must_use]
    pub fn payloads(&self) -> Payloads<'_> {
        Payloads::new(self.effects.as_ref(), &self.layout)
    }

    /// What ended this writer, if anything did.
    #[must_use]
    pub fn damage(&self) -> Option<&str> {
        self.damage.as_deref()
    }

    /// The size of the open segment, which the engine compares with its
    /// rotation limit.
    #[must_use]
    pub const fn segment_bytes(&self) -> u64 {
        self.segment_bytes
    }

    /// Appends a record, and syncs it when its class requires.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::CredentialInExecutable`] with nothing written
    /// and the writer intact, and [`WriteError::Damaged`] when it is damaged.
    pub fn append(&mut self, body: RecordBody) -> Result<Appended, WriteError> {
        self.check_usable()?;
        let mut found = false;
        fields::executable(&body, &mut |text| {
            found = found || self.redactor.finds_credential(text);
        });
        if found {
            return Err(WriteError::CredentialInExecutable);
        }
        self.write_body(body)
    }

    /// Appends a copy of `recorded`, a policy already in the session tree,
    /// verbatim apart from `source`.
    ///
    /// Its executable text was checked where it entered the tree, so it is
    /// not checked again: a value that became a known credential since must
    /// not make a copy fail on every resume, and the copy adds nothing the
    /// records do not already hold.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when the writer is damaged.
    pub(crate) fn append_policy_copy(
        &mut self,
        recorded: &Policy,
        source: ConfigSource,
    ) -> Result<Appended, WriteError> {
        self.check_usable()?;
        self.write_body(RecordBody::Policy(Policy {
            source,
            ..recorded.clone()
        }))
    }

    /// Redacts, encodes and writes a record whose executable text was
    /// checked, or repeats recorded text verbatim.
    fn write_body(&mut self, mut body: RecordBody) -> Result<Appended, WriteError> {
        let redacted = self.redact(&mut body);
        let synced = body.syncs_immediately();
        let seq = self.next_seq;
        let (mut line, record) = self
            .encode(seq, body, redacted)
            .map_err(|reason| self.damaged(reason))?;
        self.write_line(&line, synced)?;
        self.next_seq = Seq(seq.0 + 1);
        line.pop();
        Ok(Appended { seq, line, record })
    }

    /// Publishes bytes as a payload before the record referencing them.
    ///
    /// The bytes are stored as given, unredacted and unchecked, so this is
    /// for image bytes and for captured output that already passed the
    /// redactor. Text that needs either belongs in a record field.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when the file cannot be published.
    pub fn publish_payload(
        &mut self,
        key: PayloadKey,
        bytes: &[u8],
    ) -> Result<PayloadRef, WriteError> {
        self.check_usable()?;
        publish(self.effects.as_ref(), &self.layout, key, bytes)
            .map_err(|error| self.damaged(io_damage("publishing a payload", &error)))
    }

    /// Makes every record written so far durable.
    ///
    /// The engine calls this at least once a second while records are
    /// pending, which bounds the delay of the deferred class.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when the sync fails.
    pub fn sync_pending(&mut self) -> Result<(), WriteError> {
        self.check_usable()?;
        if self.unsynced {
            self.sync()?;
        }
        Ok(())
    }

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
        self.check_usable()?;
        let segment = self.header.segment + 1;
        let first_seq = Seq(self.next_seq.0 + 1);
        let mut header = self.header.clone();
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
        self.append(RecordBody::SegmentClosed(SegmentClosed {
            next: Layout::segment_name(segment),
            next_header: Box::new(next_header),
        }))?;
        let file = publish_segment(self.effects.as_ref(), &self.layout, segment, &line)
            .and_then(|()| self.effects.open_append(&self.layout.segment(segment)))
            .map_err(|error| self.damaged(io_damage("rotating", &error)))?;
        self.file = file;
        self.header = header;
        self.next_seq = Seq(first_seq.0 + 1);
        self.segment_bytes = line.len() as u64;
        self.unsynced = false;
        Ok(())
    }

    fn check_usable(&self) -> Result<(), WriteError> {
        match &self.damage {
            Some(reason) => Err(WriteError::Damaged(reason.clone())),
            None => Ok(()),
        }
    }

    fn damaged(&mut self, reason: String) -> WriteError {
        self.damage = Some(reason.clone());
        WriteError::Damaged(reason)
    }

    fn redact(&self, body: &mut RecordBody) -> bool {
        let mut changed = false;
        fields::presentation(body, &mut |text| {
            if let Cow::Owned(clean) = self.redactor.redact(text) {
                *text = clean;
                changed = true;
            }
        });
        changed
    }

    /// Serializes a record, spilling what the bounds require.
    ///
    /// A line that cannot be parsed back is handled like an oversized one:
    /// JSON nested past the parser's depth limit would otherwise refuse the
    /// whole session on the next open, and it reads fine from its own payload.
    fn encode(
        &self,
        seq: Seq,
        mut body: RecordBody,
        redacted: bool,
    ) -> Result<(String, Record), String> {
        self.spill_oversized(seq, &mut body)?;
        let mut record = Record {
            seq,
            at: self.effects.now(),
            body,
            redacted,
        };
        loop {
            let line = encode_line(&record).map_err(|e| format!("serializing: {e}"))?;
            if line.len() <= MAX_LINE_BYTES
                && let Ok(parsed) = serde_json::from_str::<Record>(&line)
            {
                return Ok((line, parsed));
            }
            if !self.spill_largest(seq, &mut record.body)? {
                return Err(format!("record {} cannot be written in bounds", seq.0));
            }
        }
    }

    fn spill_oversized(&self, seq: Seq, body: &mut RecordBody) -> Result<(), String> {
        for mut slot in fields::spillable(body) {
            let oversized = inline_len(&slot)?.is_some_and(|len| len > MAX_INLINE_BYTES);
            if oversized || slot.value.reads_as_reference() {
                self.spill(seq, &mut slot)?;
            }
        }
        Ok(())
    }

    /// Spills the largest field still inline, and says whether there was one.
    fn spill_largest(&self, seq: Seq, body: &mut RecordBody) -> Result<bool, String> {
        let mut largest = None;
        for slot in fields::spillable(body) {
            let Some(len) = inline_len(&slot)? else {
                continue;
            };
            if largest.as_ref().is_none_or(|(most, _)| len > *most) {
                largest = Some((len, slot));
            }
        }
        match largest {
            Some((_, mut slot)) => self.spill(seq, &mut slot).map(|()| true),
            None => Ok(false),
        }
    }

    fn spill(&self, seq: Seq, slot: &mut Slot<'_>) -> Result<(), String> {
        let key = PayloadKey::of_field(seq, &slot.field)
            .map_err(|error| format!("field {}: {error}", slot.field))?;
        let reference = match field_bytes(slot)? {
            Some(bytes) => publish(self.effects.as_ref(), &self.layout, key, &bytes)
                .map_err(|error| io_damage("publishing a payload", &error))?,
            None => return Ok(()),
        };
        slot.value.spill(reference);
        Ok(())
    }

    fn write_line(&mut self, line: &str, synced: bool) -> Result<(), WriteError> {
        let expected = self.segment_bytes + line.len() as u64;
        let written = self
            .file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.size());
        match written {
            Ok(size) if size == expected => {}
            Ok(size) => {
                return Err(self.damaged(format!("segment is {size} bytes, expected {expected}")));
            }
            Err(error) => return Err(self.damaged(io_damage("appending a record", &error))),
        }
        self.segment_bytes = expected;
        self.unsynced = true;
        if synced { self.sync() } else { Ok(()) }
    }

    fn sync(&mut self) -> Result<(), WriteError> {
        self.file
            .sync_data()
            .map_err(|error| self.damaged(io_damage("syncing a record", &error)))?;
        self.unsynced = false;
        Ok(())
    }
}

fn field_bytes<'a>(slot: &'a Slot<'_>) -> Result<Option<Cow<'a, [u8]>>, String> {
    slot.value
        .inline_bytes()
        .map_err(|error| format!("serializing a field: {error}"))
}

fn inline_len(slot: &Slot<'_>) -> Result<Option<usize>, String> {
    Ok(field_bytes(slot)?.map(|bytes| bytes.len()))
}

pub(super) fn encode_line(record: &Record) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(record)?;
    line.push('\n');
    Ok(line)
}

pub(super) fn take_lock(
    effects: &dyn Effects,
    layout: &Layout,
    at: &str,
) -> Result<LockGuard, WriteError> {
    let owner = format!("pid {} since {at}", std::process::id());
    match effects.try_lock(&layout.lock(), &owner) {
        Ok(LockAttempt::Held(guard)) => Ok(guard),
        Ok(LockAttempt::Busy { owner }) => Err(WriteError::InUse { owner }),
        Err(error) => Err(WriteError::Create(error)),
    }
}

/// The directory holding `path`. A relative path's last parent is empty,
/// which no system call accepts, and the walk upward ends at the working
/// directory.
fn containing_dir(path: &Path) -> Option<&Path> {
    let working_dir = Path::new(".");
    match path.parent() {
        _ if path == working_dir => None,
        Some(parent) if parent.as_os_str().is_empty() => Some(working_dir),
        parent => parent,
    }
}

fn try_create_dir(effects: &dyn Effects, dir: &Path) -> io::Result<bool> {
    match effects.create_dir(dir) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Creates `dir` and any missing parents, each with its name synced into its
/// parent, since a synced record is worth nothing if a crash can lose its
/// directory. An existing name is synced too, because existing proves nothing:
/// an earlier attempt may have failed that very sync. Only denied permission
/// excuses that, on the ground that a parent we may not read is not one we
/// made.
pub(super) fn create_dir_durably(effects: &dyn Effects, dir: &Path) -> io::Result<()> {
    let Some(parent) = containing_dir(dir) else {
        return Ok(());
    };
    create_dir_durably(effects, parent)?;
    let created = try_create_dir(effects, dir)?;
    match effects.sync_dir(parent) {
        Err(error) if !created && error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        synced => synced,
    }
}

fn refuse_existing(effects: &dyn Effects, layout: &Layout) -> Result<(), WriteError> {
    let names = effects.list(layout.dir()).map_err(WriteError::Create)?;
    let is_segment = |name: &std::ffi::OsString| {
        name.to_str()
            .and_then(Layout::parse_segment_name)
            .is_some_and(|(_, temporary)| !temporary)
    };
    if names.iter().any(is_segment) {
        Err(WriteError::Exists)
    } else {
        Ok(())
    }
}

/// Writes a complete segment header under a temporary name and renames it
/// into place, so that a segment name always means a whole header.
pub(super) fn publish_segment(
    effects: &dyn Effects,
    layout: &Layout,
    segment: u32,
    line: &str,
) -> io::Result<()> {
    let tmp = layout.segment_tmp(segment);
    write_durably(effects, &tmp, line.as_bytes())?;
    effects.rename(&tmp, &layout.segment(segment))?;
    effects.sync_dir(layout.dir())
}

/// A payload is immutable once published: a durable record may already
/// reference it by hash, so an existing file is never replaced.
fn publish(
    effects: &dyn Effects,
    layout: &Layout,
    key: PayloadKey,
    bytes: &[u8],
) -> io::Result<PayloadRef> {
    let path = layout.payload(&key);
    match effects.read(&path) {
        Ok(existing) if existing == bytes => {}
        Ok(_) => {
            let message = format!("payload {} already holds other bytes", key.as_str());
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, message));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            write_durably(effects, &path, bytes)?;
            effects.sync_dir(&layout.payloads())?;
        }
        Err(error) => return Err(error),
    }
    Ok(PayloadRef {
        payload: key,
        bytes: bytes.len() as u64,
        hash: ContentHash::of(bytes),
    })
}

/// Writes a new file whole: a length that came up short here would otherwise
/// be published under a name that promises the full content.
pub(super) fn write_durably(effects: &dyn Effects, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = effects.create(path)?;
    file.write_all(bytes)?;
    let size = file.size()?;
    if size != bytes.len() as u64 {
        let message = format!("wrote {size} of {} bytes", bytes.len());
        return Err(io::Error::new(io::ErrorKind::WriteZero, message));
    }
    file.sync_data()
}

#[cfg(test)]
mod tests;
