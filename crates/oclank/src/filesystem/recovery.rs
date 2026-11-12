//! Recovery observes recorded edit targets without resolving tool arguments or changing files.

use oclank_core::record::{Inspected, Inspector};

#[cfg(unix)]
mod unix;

/// Compares files in each owning session's recorded worktree.
pub(crate) struct RecoveryInspector;

impl Inspector for RecoveryInspector {
    fn inspect(&self, worktree: &str, path: &str) -> Inspected {
        #[cfg(unix)]
        {
            unix::inspect(worktree, path)
                .unwrap_or_else(|error| Inspected::Unavailable(error.kind().to_string()))
        }
        #[cfg(not(unix))]
        {
            let _ = (worktree, path);
            Inspected::Unavailable("executable-mode inspection is unsupported".into())
        }
    }
}

#[cfg(test)]
mod tests;
