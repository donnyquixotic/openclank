//! Session creation publishes only a complete, synced first header.

use std::io;
use std::sync::Arc;

use super::super::durable::{
    containing_dir, create_dir_durably, encode_line, publish_segment, take_lock,
};
use super::super::{
    Effects, Header, Layout, MAX_LINE_BYTES, ParentRef, Record, RecordBody, SCHEMA, Seq, SessionId,
};
use super::{WriteError, Writer, capture};
use crate::redact::Redactor;

/// The longest header line, leaving room for the closing record that
/// carries it whole.
const MAX_HEADER_BYTES: usize = MAX_LINE_BYTES / 2;

/// What creating a session needs to know.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug)]
pub struct NewSession {
    pub id: SessionId,
    pub repository: String,
    pub worktree: String,
    /// Set only after current Git-directory selection has been validated.
    pub git: Option<super::super::GitDirectories>,
    pub branch: Option<String>,
    /// Set for a child session.
    pub parent: Option<ParentRef>,
}

pub(super) fn validate_identity(
    repository: &str,
    worktree: &str,
    git: Option<&super::super::GitDirectories>,
    redactor: &Redactor,
) -> Result<(), WriteError> {
    let Some(git) = git else { return Ok(()) };
    super::super::git_identity::validate_path(repository)?;
    super::super::git_identity::validate_path(worktree)?;
    if [repository, worktree, git.git_dir(), git.common_dir()]
        .into_iter()
        .any(|path| redactor.finds_credential(path))
    {
        return Err(WriteError::CredentialInExecutable);
    }
    Ok(())
}

impl Writer {
    /// Creates the session directory and its first segment.
    ///
    /// The first segment appears under its name only with a complete, synced
    /// header, so a crash here leaves no session rather than a broken one.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::InvalidIdentityPath`] or
    /// [`WriteError::CredentialInExecutable`] before I/O for invalid bound identity,
    /// [`WriteError::InUse`] when the lock is held,
    /// [`WriteError::Exists`] when a segment is already there, and
    /// [`WriteError::Create`] for a failed system call.
    pub fn create(
        effects: Arc<dyn Effects>,
        redactor: Arc<Redactor>,
        layout: Layout,
        session: NewSession,
    ) -> Result<Self, WriteError> {
        validate_identity(
            &session.repository,
            &session.worktree,
            session.git.as_ref(),
            &redactor,
        )?;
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
            git: session.git,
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
            captures: capture::Publications::default(),
            _lock: lock,
        })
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
