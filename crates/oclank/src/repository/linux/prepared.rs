//! The read tools' prepared calls: each runs its tool once its intent is
//! durable, or reports the failure preparation found.

use oclank_core::tools::{GrepArgs, ListArgs, PreparedRead, ReadArgs, ReadFailure, Stop};

use super::RepositoryReads;

pub(super) struct PreparedGrep {
    pub(super) reads: RepositoryReads,
    pub(super) args: GrepArgs,
}

impl PreparedRead for PreparedGrep {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.grep(&self.args, stop)
    }
}

pub(super) struct PreparedList {
    pub(super) reads: RepositoryReads,
    pub(super) args: ListArgs,
}

impl PreparedRead for PreparedList {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.list(&self.args, stop)
    }
}

pub(super) struct PreparedFileRead {
    pub(super) reads: RepositoryReads,
    pub(super) args: ReadArgs,
}

impl PreparedRead for PreparedFileRead {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.read(&self.args, stop)
    }
}

/// A call that failed before its decision, which reports that failure.
pub(super) struct Refused(pub(super) ReadFailure);

impl PreparedRead for Refused {
    fn run(self: Box<Self>, _: &Stop) -> Result<String, ReadFailure> {
        Err(self.0)
    }
}
