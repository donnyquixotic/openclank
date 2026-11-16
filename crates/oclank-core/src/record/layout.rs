//! Where a session's files live, so the format is named in one place.

use std::path::{Path, PathBuf};

use super::types::{PayloadKey, Seq, SessionId};

/// The files of one session directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    dir: PathBuf,
}

impl Layout {
    /// The layout rooted at the session directory `dir`.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The session directory, whose sync makes a segment's name durable.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The directory of `session` beside this one, where a child this
    /// session spawned keeps its records; `None` for a directory at the root.
    #[must_use]
    pub fn sibling(&self, session: SessionId) -> Option<Self> {
        let sessions = self.dir.parent()?;
        Some(Self::new(sessions.join(session.to_string())))
    }

    /// The file name of the segment numbered `segment`.
    #[must_use]
    pub fn segment_name(segment: u32) -> String {
        format!("records-{segment:06}.jsonl")
    }

    /// A file name's segment number, and whether it is the temporary name.
    #[must_use]
    pub fn parse_segment_name(name: &str) -> Option<(u32, bool)> {
        let stem = name.strip_suffix(".tmp");
        let number = stem
            .unwrap_or(name)
            .strip_prefix("records-")?
            .strip_suffix(".jsonl")?
            .parse()
            .ok()?;
        Some((number, stem.is_some()))
    }

    /// The path of the segment numbered `segment`.
    #[must_use]
    pub fn segment(&self, segment: u32) -> PathBuf {
        self.dir.join(Self::segment_name(segment))
    }

    /// Where the segment numbered `segment` is prepared before its rename.
    #[must_use]
    pub fn segment_tmp(&self, segment: u32) -> PathBuf {
        self.dir.join(Self::segment_name(segment) + ".tmp")
    }

    /// The advisory lock, held for the life of the writing process.
    #[must_use]
    pub fn lock(&self) -> PathBuf {
        self.dir.join("lock")
    }

    /// The directory holding one file per spilled field.
    #[must_use]
    pub fn payloads(&self) -> PathBuf {
        self.dir.join("payloads")
    }

    /// The file named by `key`.
    #[must_use]
    pub fn payload(&self, key: &PayloadKey) -> PathBuf {
        self.payloads().join(key.as_str())
    }

    /// The directory holding the saved output of commands.
    #[must_use]
    pub fn outputs(&self) -> PathBuf {
        self.dir.join("output")
    }

    /// The saved output of the command `op` ran.
    #[must_use]
    pub fn output(&self, op: Seq) -> PathBuf {
        self.outputs().join(format!("{}.txt", op.0))
    }

    /// The file name of the marker that survives a crash during a tail
    /// repair.
    pub(super) const REPAIR_MARKER: &str = "repair.pending";

    /// The marker that survives a crash during a tail repair.
    #[must_use]
    pub fn repair_marker(&self) -> PathBuf {
        self.dir.join(Self::REPAIR_MARKER)
    }

    /// Where the repair marker is prepared before its rename.
    #[must_use]
    pub fn repair_marker_tmp(&self) -> PathBuf {
        self.dir.join(format!("{}.tmp", Self::REPAIR_MARKER))
    }
}
