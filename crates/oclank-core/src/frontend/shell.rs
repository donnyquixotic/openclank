//! Transient command menus bind answers and actual rendered displays to an operation and stage.

use crate::record::Op;
use serde::Serialize;

/// A command menu generation; returning from a preview always creates another generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct ShellPromptId {
    pub op: Op,
    pub generation: u64,
}
impl ShellPromptId {
    /// The initial menu whose complete display is recorded by `approval_requested`.
    #[must_use]
    pub const fn initial(op: Op) -> Self {
        Self { op, generation: 0 }
    }
}

/// Menus are transient; only accepting the exact rule preview records an always answer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum ShellMenu {
    /// Adds options without replacing the initial display or its measured fit.
    Initial {
        always: bool,
    },
    Command {
        display: String,
        always: bool,
    },
    Rule {
        display: String,
    },
}

/// An answer must belong to the exact currently open menu and be offered by that stage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellAnswer {
    Yes,
    No,
    Always,
    Accept,
    Back,
}
