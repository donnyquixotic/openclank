//! Session files in the data directory: `<id>/session.jsonl`, with the
//! saved output of long commands and the files' contents kept for undo
//! beside it.
//!
//! One process writes a session at a time, under an advisory lock that dies
//! with the process and names it. Another process asks the holder to let go
//! by leaving an empty claim beside the lock, which the holder only looks
//! for and the next open removes. Opening a session again cuts off a torn
//! final line, which is all a crash mid-append can leave, and refuses a file
//! another version wrote: one in another schema, or holding a record type
//! this build doesn't know.

use std::borrow::Cow;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use serde_json::error::Category;

use super::{Forked, Op, Record, RecordBody, Repair, SCHEMA, Seq, SessionId, UserInput, time};
use crate::redact::Redactor;

/// The records, inside a session's directory.
const RECORDS: &str = "session.jsonl";

/// The file whose lock marks the session as open.
const LOCK: &str = "lock";

/// The file another process leaves beside the lock to ask the holder to
/// let go.
const CLAIM: &str = "claim";

/// Why a record could not be written. The session stops after one, and the
/// next open repairs whatever the failed append left.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The file could not be created, written or synced.
    #[error("the session file: {0}")]
    Io(#[from] io::Error),
    /// The record could not be encoded, or its redacted line read back.
    #[error("encoding a record: {0}")]
    Encode(#[from] serde_json::Error),
}

/// Why a session could not be opened again.
#[derive(Debug, thiserror::Error)]
#[expect(missing_docs, reason = "each variant's message says what it is")]
pub enum OpenError {
    #[error("no session {0} in this data directory")]
    NotFound(SessionId),
    #[error("session {id} is open in another OpenClank process")]
    InUse {
        id: SessionId,
        /// That process's id, where its lock says.
        pid: Option<u32>,
    },
    #[error(
        "session {id} was written by another version of OpenClank, in record schema {schema}; \
         this build reads schema {SCHEMA}"
    )]
    Schema { id: SessionId, schema: u64 },
    /// Valid JSON that is not a record this build reads, such as a record
    /// type added later.
    #[error(
        "session {id} was written by another version of OpenClank: line {line} holds a record \
         this build doesn't know"
    )]
    UnknownRecord {
        id: SessionId,
        /// From 1.
        line: usize,
    },
    #[error("session {id}, line {line}: {reason}")]
    Corrupt {
        id: SessionId,
        /// From 1.
        line: usize,
        reason: String,
    },
    #[error("session {id}: {source}")]
    Io {
        id: SessionId,
        #[source]
        source: io::Error,
    },
}

/// A record as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Appended {
    /// Exactly as the file holds it, without its newline.
    pub line: String,
    /// The line as a reader parses it.
    pub record: Record,
}

/// A session opened again, its records read and its file repaired.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
pub struct Opened {
    pub writer: Writer,
    /// Every record in the file, the repair included.
    pub records: Vec<Record>,
}

/// A session in the data directory, as a list of sessions shows it.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: SessionId,
    pub workspace: String,
    /// When its header was written.
    pub started_at: String,
    /// The text of its first input, if it has one.
    pub first_input: Option<String>,
    /// The session whose `delegate` call started it, for a delegated
    /// agent's session.
    pub parent: Option<SessionId>,
    /// When its file was last written, where the system says.
    pub used: Option<SystemTime>,
    /// Whether it is a fork, whose first input is the first after its
    /// point.
    pub forked: bool,
}

/// The one writer of a session's file, holding its lock.
pub struct Writer {
    file: File,
    dir: PathBuf,
    session: SessionId,
    next_seq: Seq,
    redactor: Arc<Redactor>,
    _lock: File,
}

impl Writer {
    /// Creates a new, empty session under `sessions`; the engine writes its
    /// header first.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Io`] when its directory or file cannot be
    /// created.
    pub fn create(sessions: &Path, redactor: Arc<Redactor>) -> Result<Self, StoreError> {
        let session = SessionId::generate();
        let dir = sessions.join(session.to_string());
        fs::create_dir_all(&dir)?;
        let lock = hold(&dir)?.ok_or_else(|| io::Error::other("a new session was locked"))?;
        let file = OpenOptions::new()
            .append(true)
            .create_new(true)
            .open(dir.join(RECORDS))?;
        Ok(Self {
            file,
            dir,
            session,
            next_seq: Seq(1),
            redactor,
            _lock: lock,
        })
    }

    /// The session this writer appends to.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// This session's record file, as a hook is told it.
    #[must_use]
    pub fn records_path(&self) -> PathBuf {
        self.dir.join(RECORDS)
    }

    /// The directory that holds this session's directory and its
    /// neighbours'.
    #[must_use]
    pub fn sessions(&self) -> &Path {
        self.dir.parent().unwrap_or(&self.dir)
    }

    /// The `seq` the next record takes.
    #[must_use]
    pub const fn next_seq(&self) -> Seq {
        self.next_seq
    }

    /// The redactor every line passes through.
    #[must_use]
    pub const fn redactor(&self) -> &Arc<Redactor> {
        &self.redactor
    }

    /// Appends a record, flushed to the operating system but not synced.
    ///
    /// # Errors
    ///
    /// Returns the [`StoreError`] that kept the record from being written.
    pub fn append(&mut self, body: RecordBody) -> Result<Appended, StoreError> {
        self.write(body, false)
    }

    /// Appends a record and syncs the file, so it survives a crash.
    ///
    /// # Errors
    ///
    /// As [`Writer::append`].
    pub fn append_synced(&mut self, body: RecordBody) -> Result<Appended, StoreError> {
        self.write(body, true)
    }

    /// Writes one line with the configured keys replaced. Every string in
    /// the record is redacted on its own, so a key cannot reach the file
    /// through any field and no replacement can change the line's shape.
    fn write(&mut self, body: RecordBody, sync: bool) -> Result<Appended, StoreError> {
        let mut record = Record {
            seq: self.next_seq,
            session: self.session,
            at: time::now(),
            body,
        };
        let mut value = serde_json::to_value(&record)?;
        if redact_strings(&mut value, &self.redactor) {
            record = serde_json::from_value(value)?;
        }
        let mut line = serde_json::to_string(&record)?;
        // One write per line, so a crash can tear only the last one.
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        line.pop();
        if sync {
            self.file.sync_data()?;
        }
        self.next_seq = Seq(self.next_seq.0 + 1);
        Ok(Appended { line, record })
    }

    /// Saves the whole output of the command or MCP call `op`, for
    /// `read_output`.
    ///
    /// # Errors
    ///
    /// Returns the [`io::Error`] that kept the file from being written.
    pub fn save_output(&self, op: Op, text: &str) -> io::Result<()> {
        let outputs = self.dir.join("output");
        fs::create_dir_all(&outputs)?;
        fs::write(outputs.join(format!("{op}.txt")), text)
    }

    /// The whole output of the command or MCP call `op`, as
    /// [`Writer::save_output`] saved it.
    ///
    /// # Errors
    ///
    /// Returns the [`io::Error`] of reading it; `NotFound` when none was
    /// saved.
    pub fn saved_output(&self, op: Op) -> io::Result<Vec<u8>> {
        fs::read(self.dir.join("output").join(format!("{op}.txt")))
    }

    /// Keeps what a file held before the edit `op`, for undo.
    ///
    /// # Errors
    ///
    /// Returns the [`io::Error`] that kept the copy from being written.
    pub fn save_preimage(&self, op: Op, bytes: &[u8]) -> io::Result<()> {
        let undo = self.dir.join("undo");
        fs::create_dir_all(&undo)?;
        fs::write(undo.join(op.to_string()), bytes)
    }

    /// What a file held before the edit `op`, as [`Writer::save_preimage`]
    /// kept it.
    ///
    /// # Errors
    ///
    /// Returns the [`io::Error`] of reading it; `NotFound` when none was
    /// kept.
    pub fn preimage(&self, op: Op) -> io::Result<Vec<u8>> {
        fs::read(self.dir.join("undo").join(op.to_string()))
    }
}

/// Redacts every string in `value`, object keys included, and says whether
/// any changed.
fn redact_strings(value: &mut Value, redactor: &Redactor) -> bool {
    match value {
        Value::String(text) => match redactor.redact(text) {
            Cow::Owned(clean) => {
                *text = clean;
                true
            }
            Cow::Borrowed(_) => false,
        },
        Value::Array(items) => items.iter_mut().fold(false, |changed, item| {
            redact_strings(item, redactor) | changed
        }),
        Value::Object(fields) => {
            let mut changed = false;
            *fields = std::mem::take(fields)
                .into_iter()
                .map(|(key, mut field)| {
                    changed |= redact_strings(&mut field, redactor);
                    let key = match redactor.redact(&key) {
                        Cow::Owned(clean) => {
                            changed = true;
                            clean
                        }
                        Cow::Borrowed(_) => key,
                    };
                    (key, field)
                })
                .collect();
            changed
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// Writes a fork of the session whose `records` these are, up to the last
/// of them: a new session under `sessions` holding them at their times and
/// numbers, its header naming that session and the last record copied.
///
/// # Errors
///
/// Returns the [`StoreError`] that kept the copy from being written.
pub fn fork(sessions: &Path, records: &[Record]) -> Result<SessionId, StoreError> {
    let mut writer = Writer::create(sessions, Arc::default())?;
    let (Some(first), Some(last)) = (records.first(), records.last()) else {
        return Err(io::Error::other("a session without records").into());
    };
    let forked = Forked {
        from: first.session,
        at: last.seq,
    };
    for record in records {
        let mut body = record.body.clone();
        if let RecordBody::Header(header) = &mut body {
            header.forked = Some(forked);
        }
        let copy = Record {
            seq: record.seq,
            session: writer.session,
            at: record.at.clone(),
            body,
        };
        let mut line = serde_json::to_string(&copy)?;
        line.push('\n');
        writer.file.write_all(line.as_bytes())?;
    }
    writer.file.sync_data()?;
    Ok(writer.session)
}

/// Takes the session's lock and writes this process's id in it, or `None`
/// when another process holds it.
fn hold(dir: &Path) -> io::Result<Option<File>> {
    let Some(mut file) = lock(dir)? else {
        return Ok(None);
    };
    file.set_len(0)?;
    write!(file, "{}", std::process::id())?;
    Ok(Some(file))
}

/// Takes the session's lock, leaving what its file says as it was, or
/// `None` when another process holds it.
fn lock(dir: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// The id of the process holding the lock in `dir`, as it wrote it there;
/// `None` when it can't be read, as on Windows, where the lock keeps others
/// from reading.
fn holder(dir: &Path) -> Option<u32> {
    fs::read_to_string(dir.join(LOCK)).ok()?.parse().ok()
}

/// Whether another process holds the session `id` under `sessions`.
#[must_use]
pub fn held(sessions: &Path, id: SessionId) -> bool {
    matches!(lock(&sessions.join(id.to_string())), Ok(None))
}

/// Whether another process asked for the session `id` under `sessions`
/// since it was opened. The claim is neither read nor followed, and only a
/// file counts as one.
#[must_use]
pub fn claimed(sessions: &Path, id: SessionId) -> bool {
    fs::symlink_metadata(sessions.join(id.to_string()).join(CLAIM))
        .is_ok_and(|claim| claim.is_file())
}

/// Opens the session `id` under `sessions` as [`open`] does, asking the
/// process that holds it to let go and waiting `within` for it to. A
/// claimant that gives up withdraws its claim before it returns, so the
/// holder doesn't let go later for nothing.
///
/// # Errors
///
/// As [`open`], with [`OpenError::InUse`] once `within` has passed.
pub fn take_over(
    sessions: &Path,
    id: SessionId,
    redactor: &Arc<Redactor>,
    within: Duration,
) -> Result<Opened, OpenError> {
    match open(sessions, id, Arc::clone(redactor)) {
        Err(OpenError::InUse { .. }) => {}
        opened => return opened,
    }
    let claim = sessions.join(id.to_string()).join(CLAIM);
    // `create_new` never follows a link at the name, and a claim already
    // there asks the same.
    if let Err(source) = OpenOptions::new().write(true).create_new(true).open(&claim)
        && source.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(OpenError::Io { id, source });
    }
    let deadline = Instant::now() + within;
    loop {
        thread::sleep(Duration::from_millis(100));
        match open(sessions, id, Arc::clone(redactor)) {
            Err(OpenError::InUse { .. }) if Instant::now() < deadline => {}
            Ok(opened) => return Ok(opened),
            Err(error) => {
                withdraw(&claim);
                return Err(error);
            }
        }
    }
}

/// Removes the claim at `path`, if there is one; a link there goes, not
/// what it names. Nothing fails for one left behind: a directory there is
/// no claim, and a file only makes a later holder let go for nothing.
fn withdraw(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Opens the session `id` under `sessions` for appending: takes its lock,
/// removes a claim meant for an earlier holder, reads its records, and cuts
/// off a torn final line, recording the repair.
///
/// # Errors
///
/// Returns [`OpenError`] for a session that is missing, open elsewhere,
/// written by another version, or holds a line that is not a record.
pub fn open(sessions: &Path, id: SessionId, redactor: Arc<Redactor>) -> Result<Opened, OpenError> {
    let dir = sessions.join(id.to_string());
    let path = dir.join(RECORDS);
    let io = |source| OpenError::Io { id, source };
    if !path.is_file() {
        return Err(OpenError::NotFound(id));
    }
    let Some(lock) = hold(&dir).map_err(io)? else {
        return Err(OpenError::InUse {
            id,
            pid: holder(&dir),
        });
    };
    withdraw(&dir.join(CLAIM));
    let bytes = fs::read(&path).map_err(io)?;
    let complete = complete_lines(&bytes);
    let mut records = parse(id, &bytes[..complete])?;
    let dropped = (bytes.len() - complete) as u64;
    if dropped > 0 {
        // Windows cannot move the end of a file through an append handle.
        OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len(complete as u64))
            .map_err(io)?;
    }
    let file = OpenOptions::new().append(true).open(&path).map_err(io)?;
    let next_seq = records.last().map_or(Seq(1), |last| Seq(last.seq.0 + 1));
    let mut writer = Writer {
        file,
        dir,
        session: id,
        next_seq,
        redactor,
        _lock: lock,
    };
    if dropped > 0 {
        let repair = RecordBody::Repair(Repair {
            dropped_bytes: dropped,
        });
        let appended = writer.append(repair).map_err(|error| match error {
            StoreError::Io(source) => io(source),
            StoreError::Encode(error) => io(io::Error::other(error)),
        })?;
        records.push(appended.record);
    }
    Ok(Opened { writer, records })
}

/// Reads the records of the session `id` under `sessions` without opening
/// it for appending; a torn final line is left out.
///
/// # Errors
///
/// As [`open`], except that a session open elsewhere reads as well.
pub fn read(sessions: &Path, id: SessionId) -> Result<Vec<Record>, OpenError> {
    let path = sessions.join(id.to_string()).join(RECORDS);
    let bytes = fs::read(&path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => OpenError::NotFound(id),
        _ => OpenError::Io { id, source },
    })?;
    parse(id, &bytes[..complete_lines(&bytes)])
}

/// The length of `bytes` up to the end of its last complete line.
fn complete_lines(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1)
}

/// The records of complete `lines`, refusing a file that does not start
/// with a header in this build's schema.
fn parse(id: SessionId, lines: &[u8]) -> Result<Vec<Record>, OpenError> {
    let corrupt = |line: usize, reason: String| OpenError::Corrupt { id, line, reason };
    let mut records = Vec::new();
    for (index, line) in lines.split_inclusive(|&byte| byte == b'\n').enumerate() {
        if index == 0 {
            check_schema(id, line)?;
        }
        let record: Record =
            serde_json::from_slice(line).map_err(|error| match error.classify() {
                Category::Data => OpenError::UnknownRecord {
                    id,
                    line: index + 1,
                },
                Category::Io | Category::Syntax | Category::Eof => {
                    corrupt(index + 1, error.to_string())
                }
            })?;
        if index == 0 && !matches!(record.body, RecordBody::Header(_)) {
            return Err(corrupt(1, "the first record is not a header".to_owned()));
        }
        records.push(record);
    }
    if records.is_empty() {
        return Err(corrupt(1, "the session has no header".to_owned()));
    }
    Ok(records)
}

/// Refuses a header in another schema before its fields are read, since
/// they may mean something else there.
fn check_schema(id: SessionId, header: &[u8]) -> Result<(), OpenError> {
    let schema = serde_json::from_slice::<Value>(header)
        .ok()
        .and_then(|value| value.get("schema").and_then(Value::as_u64));
    match schema {
        Some(schema) if schema != u64::from(SCHEMA) => Err(OpenError::Schema { id, schema }),
        _ => Ok(()),
    }
}

/// The sessions under `sessions` that this build can read, oldest first.
/// A file it cannot read is left out; opening it says why.
///
/// # Errors
///
/// Returns the [`io::Error`] of a `sessions` directory that cannot be read;
/// a missing one holds no sessions.
pub fn list(sessions: &Path) -> io::Result<Vec<Listed>> {
    let entries = match fs::read_dir(sessions) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut listed = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        if let Some(session) = summary(id, &entry.path().join(RECORDS)) {
            listed.push(session);
        }
    }
    listed.sort_by_key(|session| session.id);
    Ok(listed)
}

/// What a list shows of the session in `path`, read up to its first input,
/// or `None` when its header cannot be read in this build's schema.
fn summary(id: SessionId, path: &Path) -> Option<Listed> {
    let file = File::open(path).ok()?;
    let used = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok();
    let mut lines = BufReader::new(file).lines();
    let first = lines.next()?.ok()?;
    check_schema(id, first.as_bytes()).ok()?;
    let header: Record = serde_json::from_str(&first).ok()?;
    let RecordBody::Header(start) = header.body else {
        return None;
    };
    // A torn final line is skipped here, as opening would cut it off. An
    // agent's link to its parent comes before its first input.
    let mut parent = None;
    let after = start.forked.map_or(Seq(0), |forked| forked.at);
    let first_input = lines.map_while(Result::ok).find_map(|line| {
        let record = serde_json::from_str::<Record>(&line).ok()?;
        match record.body {
            RecordBody::UserInput(input) if record.seq > after => Some(input.text),
            RecordBody::ChildOf(link) => {
                parent = Some(link.parent);
                None
            }
            _ => None,
        }
    });
    Some(Listed {
        id,
        workspace: start.workspace,
        started_at: header.at,
        first_input,
        parent,
        used,
        forked: start.forked.is_some(),
    })
}

/// How much of the file [`last_input`] reads at a time.
const BLOCK: u64 = 64 * 1024;

/// How far into a line its record's type is sure to be: after its
/// sequence number, session and time.
const TYPE_WITHIN: usize = 256;

/// How an input's line names its type.
const USER_INPUT: &[u8] = br#""type":"user_input""#;

/// The text of the last input in the session `id` under `sessions` that
/// `wanted` accepts, found by reading the file backward from its end, so
/// a long session costs its tail and the start of each line in it. A line
/// that isn't a record, such as a torn final one, is passed over.
pub fn last_input(
    sessions: &Path,
    id: SessionId,
    wanted: impl Fn(&UserInput) -> bool,
) -> Option<String> {
    let mut file = File::open(sessions.join(id.to_string()).join(RECORDS)).ok()?;
    let mut line_end = file.metadata().ok()?.len();
    let mut scanned = line_end;
    let mut block = Vec::new();
    while scanned > 0 {
        let start = scanned.saturating_sub(BLOCK);
        block.resize(usize::try_from(scanned - start).ok()?, 0);
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut block).ok()?;
        for at in (0..block.len()).rev().filter(|&at| block[at] == b'\n') {
            let newline = start + u64::try_from(at).ok()?;
            if let Some(text) = input_in(&mut file, newline + 1..line_end, &wanted) {
                return Some(text);
            }
            line_end = newline;
        }
        scanned = start;
    }
    input_in(&mut file, 0..line_end, &wanted)
}

/// The input's text when the line at `range` of `file` is an input
/// `wanted` accepts; only the line's start is read when it isn't one.
fn input_in(
    file: &mut File,
    range: std::ops::Range<u64>,
    wanted: impl Fn(&UserInput) -> bool,
) -> Option<String> {
    let length = usize::try_from(range.end - range.start).ok()?;
    let mut line = vec![0; length.min(TYPE_WITHIN)];
    file.seek(SeekFrom::Start(range.start)).ok()?;
    file.read_exact(&mut line).ok()?;
    if !line.windows(USER_INPUT.len()).any(|at| at == USER_INPUT) {
        return None;
    }
    let peeked = line.len();
    line.resize(length, 0);
    file.read_exact(&mut line[peeked..]).ok()?;
    match serde_json::from_slice::<Record>(&line).ok()?.body {
        RecordBody::UserInput(input) if wanted(&input) => Some(input.text),
        _ => None,
    }
}
