//! The tools of the MCP servers in your own configuration. The program
//! starts the servers and speaks the protocol; the engine offers their
//! tools beside its own, asks before each call unless a rule allows it, and
//! records a call as it records any other.

use crate::record::JsonObject;
use crate::tools::{Stop, Stopped};

/// The prefix of every MCP tool's name.
pub const PREFIX: &str = "mcp__";

/// A server's tool, as a turn offers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpTool {
    /// `mcp__<server>__<tool>`, every character outside `[A-Za-z0-9_-]`
    /// made `_`.
    pub name: String,
    /// `mcp__<server>`, the rule that names its whole server.
    pub server: String,
    /// The server's own description.
    pub description: String,
    /// The JSON Schema of its arguments, as the server gives it.
    pub parameters: JsonObject,
}

/// How a call failed.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Stopped by a cancel or the call's timeout; the server may still act
    /// on it.
    #[error("{0}")]
    Stopped(Stopped),
    /// The server is gone, or answered with an error or a reply that isn't
    /// the protocol's.
    #[error("{0}")]
    Failed(String),
}

/// What a call returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpResult {
    /// Its content as text, a block that isn't text named by its kind.
    pub text: String,
    /// Whether the server said the tool failed.
    pub failed: bool,
}

/// The servers a session started.
pub trait McpServers: Send + Sync {
    /// The tools of the servers that are running, as each last listed them.
    fn tools(&self) -> Vec<McpTool>;

    /// Calls the tool named `name` with `args`.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Stopped`] once `stop` fires, telling the server
    /// the request is cancelled, and [`McpError::Failed`] when the server
    /// can't answer it.
    fn call(&self, name: &str, args: &JsonObject, stop: &Stop) -> Result<McpResult, McpError>;
}
