//! Source-reload prompts are separate from operation approvals and never enter session records.

use serde::Serialize;

use crate::record::PermissionMode;

/// One displayed comparison; tokens are never reused within a session invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PermissionPromptId(pub(crate) u64);

/// User-facing source-load progress after raw credential screening.
#[expect(
    missing_docs,
    reason = "Plain event fields and variants describe their payload; the type documents the boundary."
)]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PermissionEvent {
    /// One local permission command was handled, after its synchronous progress or refusal.
    /// Automatic source attempts emit no acknowledgement; asynchronous completion may follow.
    CommandHandled,
    Loading,
    Question {
        id: PermissionPromptId,
        display: String,
    },
    Applied {
        mode: PermissionMode,
        max_mode: PermissionMode,
        diagnostics: Vec<String>,
    },
    Stopped {
        message: String,
    },
}
