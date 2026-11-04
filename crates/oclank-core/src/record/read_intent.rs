//! Fixed record evidence for in-process reads; admission relationships are separate.

use super::{ContentHash, Mode, SandboxKind, ToolIntent};
use serde::{Deserialize, Serialize};

/// The intended contents and mode recorded before a file write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfterImage {
    pub hash: ContentHash,
    pub mode: Mode,
}

/// A recorded execution mechanism, insufficient alone to prove confinement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadExecution {
    /// Only built-in read handlers; recovery also needs matching admission evidence.
    InProcess,
}

impl ToolIntent {
    /// Checks fixed read fields; call, turn and permission links remain unproven.
    pub(crate) fn has_read_shape(&self) -> bool {
        match self.read_execution {
            Some(ReadExecution::InProcess) => {
                matches!(self.tool.as_str(), "read_output" | "read" | "list" | "grep")
                    && self.preimage.is_none()
                    && self.after.is_none()
                    && self.observed_absent.is_empty()
                    && self.sandbox.applied == SandboxKind::None
                    && !self.sandbox.network
                    && !self.sandbox.signals_scoped
                    && self.env_policy == ContentHash::of(b"{}")
                    && self.timeout_ms > 0
                    && self.child.is_none()
                    && self.child_budget_usd.is_none()
            }
            None => false,
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
