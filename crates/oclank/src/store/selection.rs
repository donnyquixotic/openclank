//! Root-session selection reads first headers without opening a writer or repairing records.

use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use oclank_core::record::{
    Effects, Header, Layout, MAX_LINE_BYTES, Record, RecordBody, Seq, SessionId,
};

use crate::repository::Binding;

/// Selection failures precede every recovery write.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("no matching root session")]
    NoSession,
    #[error("child sessions cannot be reopened directly")]
    Child,
    #[error("the first session header is invalid or incomplete")]
    InvalidHeader,
    #[error("the first session header: {0}")]
    Header(#[from] serde_json::Error),
    #[error("selecting the session: {0}")]
    Io(#[from] io::Error),
}

/// Checks root membership before the locked opener can repair or settle anything.
pub(crate) fn root(effects: &dyn Effects, layout: &Layout) -> Result<Header, Error> {
    let file = effects.open_read(&layout.segment(1))?;
    let mut line = Vec::new();
    BufReader::new(file.take(MAX_LINE_BYTES as u64 + 1)).read_until(b'\n', &mut line)?;
    if line.len() > MAX_LINE_BYTES || line.last() != Some(&b'\n') {
        return Err(Error::InvalidHeader);
    }
    let record: Record = serde_json::from_slice(&line)?;
    let RecordBody::Header(header) = record.body else {
        return Err(Error::InvalidHeader);
    };
    if record.seq != Seq(1)
        || header.first_seq != Seq(1)
        || header.segment != 1
        || header.previous.is_some()
        || header.session.0.get_version_num() != 7
        || layout.dir().file_name() != Some(OsStr::new(&header.session.to_string()))
    {
        return Err(Error::InvalidHeader);
    }
    if header.parent.is_some() {
        return Err(Error::Child);
    }
    Ok(header)
}

/// Chooses by UUID order, leaving validation and locking of the winner to recovery.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "The --continue selector is not connected to the recovery interface"
    )
)]
pub(crate) fn latest(
    effects: &dyn Effects,
    data: &Path,
    binding: &Binding,
) -> Result<Layout, Error> {
    let sessions = data.join("sessions");
    let names = match effects.list(&sessions) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Error::NoSession),
        Err(error) => return Err(error.into()),
    };
    let (repository, worktree) = match binding {
        Binding::Repository {
            repository,
            worktree,
            ..
        } => (repository, worktree),
        Binding::Plain(root) | Binding::Unbound(root) => (root, root),
    };
    let mut winner = None;
    for name in names {
        let Some(id) = session_id(&name) else {
            continue;
        };
        let layout = Layout::new(sessions.join(name));
        // An unreadable first header is not a candidate; a corrupt later record still is.
        let Ok(header) = root(effects, &layout) else {
            continue;
        };
        if header.repository == *repository
            && header.worktree == *worktree
            && winner.as_ref().is_none_or(|(known, _)| id > *known)
        {
            winner = Some((id, layout));
        }
    }
    winner.map(|(_, layout)| layout).ok_or(Error::NoSession)
}

fn session_id(name: &OsStr) -> Option<SessionId> {
    let text = name.to_str()?;
    let id: SessionId = serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()?;
    (id.0.get_version_num() == 7 && id.to_string() == text).then_some(id)
}

#[cfg(test)]
mod tests;
