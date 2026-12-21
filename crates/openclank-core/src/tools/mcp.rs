//! The tools of the MCP servers in your own configuration. The program
//! starts the servers and speaks the protocol; the engine offers their
//! tools beside its own, asks before each call unless a rule allows it, and
//! records a call as it records any other.

use crate::provider::ToolSpec;
use crate::record::JsonObject;
use crate::tools::{Stop, Stopped};

/// The prefix of every MCP tool's name.
pub const PREFIX: &str = "mcp__";

/// Context7's server, up-to-date library documentation for agents, which
/// setup and `/mcp` offer. Its two tools look documentation up and change
/// nothing.
pub const CONTEXT7_URL: &str = "https://mcp.context7.com/mcp";

/// The variable whose key, when set, raises Context7's limits.
pub const CONTEXT7_KEY: &str = "CONTEXT7_API_KEY";

/// Where Context7's key goes, said when it's added without one.
pub const CONTEXT7_KEY_HINT: &str = "For higher limits, get a key from context7.com, set CONTEXT7_API_KEY, and add `bearer_token_env_var = \"CONTEXT7_API_KEY\"` to its table.";

/// The question setup asks and `/mcp` offers, saying where queries go: the
/// policy is Upstash's, whose project Context7 is.
pub const CONTEXT7_OFFER: &str = "Add Context7, up-to-date library documentation for agents? Your library questions are sent to Context7 (Upstash): https://upstash.com/privacy";

/// The rule that names the whole server of the tool `name`: `mcp__github`
/// for `mcp__github__search`, or `None` for a name that isn't an MCP tool's.
/// A server's name has no `__` and doesn't end in `_`, so the first `__`
/// after the prefix ends it.
///
/// ```
/// use openclank_core::tools::mcp::server_rule;
///
/// assert_eq!(server_rule("mcp__github__search"), Some("mcp__github"));
/// assert_eq!(server_rule("mcp__github___private"), Some("mcp__github"));
/// assert_eq!(server_rule("read_file"), None);
/// ```
#[must_use]
pub fn server_rule(name: &str) -> Option<&str> {
    let server = name.strip_prefix(PREFIX)?.find("__")?;
    name.get(..PREFIX.len() + server)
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
    /// The tools of the servers that are running, as each last listed them,
    /// each named `mcp__<server>__<tool>`.
    fn tools(&self) -> Vec<ToolSpec>;

    /// Calls the tool named `name` with `args`.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Stopped`] once `stop` fires, telling the server
    /// the request is cancelled, and [`McpError::Failed`] when the server
    /// can't answer it.
    fn call(&self, name: &str, args: &JsonObject, stop: &Stop) -> Result<McpResult, McpError>;
}
