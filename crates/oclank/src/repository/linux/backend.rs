//! Each prepared read owns the effective additions supplied by its session.

use std::sync::Arc;

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{Prepared, ReadBackend, ReadCall, ReadFailure, ReadTool, Stop};

use super::prepared::{PreparedFileRead, PreparedGrep, PreparedList, Refused};
use super::{Aliases, Located, RepositoryReads, context_failure};

impl ReadBackend for RepositoryReads {
    fn implements(&self, tool: ReadTool) -> bool {
        match tool {
            ReadTool::Grep | ReadTool::List | ReadTool::Read => true,
        }
    }

    fn turn_guidance(
        &self,
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        self.scoped(exclusions).guidance(stop)
    }

    fn prepare(&self, call: &ReadCall, exclusions: &SecretExclusions, stop: &Stop) -> Prepared {
        self.scoped(exclusions).prepare_call(call, stop)
    }
}

impl RepositoryReads {
    /// Captures this call's additions beside its shared native context and observations.
    fn scoped(&self, exclusions: &SecretExclusions) -> Self {
        Self {
            reach: Arc::clone(&self.reach),
            worktree: self.worktree.clone(),
            exclusions: exclusions.clone(),
            guidance: Arc::clone(&self.guidance),
            observations: Arc::clone(&self.observations),
        }
    }

    fn guidance(&self, stop: &Stop) -> Result<String, ReadFailure> {
        let root = self
            .reach
            .context
            .directory(stop.deadline(), stop.cancel())
            .map_err(context_failure)?;
        let observed = self.observe_guidance(&root, &[], &Aliases::default(), stop)?;
        let mut turn = self.turn()?;
        turn.reset();
        turn.supply(vec![(String::new(), observed)])
    }

    fn prepare_call(self, call: &ReadCall, stop: &Stop) -> Prepared {
        match call {
            ReadCall::Read(args) => match self.forget(args.path()).and_then(|_| {
                self.locate(
                    args.path(),
                    stop,
                    |_, _, _| Ok(()),
                    |_, resolved| {
                        self.observations()?.retire(&resolved.stored());
                        Ok(())
                    },
                )
            }) {
                Ok(Located::Excluded) => Prepared::Excluded,
                Ok(Located::Missing | Located::Found(())) => {
                    Prepared::Ready(Box::new(PreparedFileRead {
                        reads: self,
                        args: args.clone(),
                    }))
                }
                // The run reports what preparation found, even if the path
                // has changed since.
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
            ReadCall::List(args) => match self.list_excluded(args.path(), stop) {
                Ok(true) => Prepared::Excluded,
                Ok(false) => Prepared::Ready(Box::new(PreparedList {
                    reads: self,
                    args: args.clone(),
                })),
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
            ReadCall::Grep(args) => match self.search_excluded(args.path(), stop) {
                Ok(true) => Prepared::Excluded,
                Ok(false) => Prepared::Ready(Box::new(PreparedGrep {
                    reads: self,
                    args: args.clone(),
                })),
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
        }
    }
}
