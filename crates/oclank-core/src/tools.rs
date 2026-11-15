//! Tool schemas and platform backend contracts validate calls and prepare their native facts.
//! Admission, permission records and dispatch belong to the session; the schema validators
//! neither open a path nor decide a permission.

mod apply;
mod arguments;
mod backend;
#[expect(
    missing_docs,
    reason = "plain boundary data: field names carry the meaning"
)]
pub mod command;
pub(crate) mod shell;
mod write;
mod write_backend;

use std::time::Duration;

use serde_json::{Value, json};

use crate::provider::ToolSpec;
use crate::record::JsonObject;
pub use apply::{Described, apply_edit, changed_since_read, describe, not_read, too_large_to_edit};
pub use arguments::{
    GrepArgs, InvalidArguments, ListArgs, MAX_LINES, MAX_PATH_CHARS, MAX_PATTERN_CHARS, ReadArgs,
    ReadCall,
};
pub use backend::{Prepared, PreparedRead, ReadBackend, ReadFailure, Stop, Stopped};
pub use shell::ShellCall;
pub use shell::input::script_source_preview;
#[cfg(feature = "test-support")]
pub use shell::input::{ScriptInput, ScriptInputError};
#[cfg(feature = "test-support")]
pub use shell::screening::{PreparedScript, ScriptRefusal};
pub use write::{
    EditArgs, MAX_EDIT_BYTES, MAX_EDIT_STRING_BYTES, MAX_WRITE_CONTENT_BYTES, WriteArgs, WriteCall,
    WriteTool,
};
pub use write_backend::{
    Change, InstallFailure, LockFailure, Preparation, PreparedChange, PreparedWrite, Target,
    WorktreeLock, WriteBackend, WriteFailure,
};

/// A read tool this build defines, in the order a turn offers them: by the
/// UTF-8 bytes of their names.
#[expect(missing_docs, reason = "each variant is the tool its name says")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadTool {
    Grep,
    List,
    Read,
}

impl ReadTool {
    /// Every read tool, in offering order.
    pub const ALL: [Self; 3] = [Self::Grep, Self::List, Self::Read];

    /// The exact name a model calls the tool by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Grep => "grep",
            Self::List => "list",
            Self::Read => "read",
        }
    }

    /// The tool whose name is exactly `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// What the model is told the tool does.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Grep => {
                "Search repository text within the result bound, honoring ignore rules and secret exclusions. Use narrow paths or patterns, then read surrounding code before editing. No matches in a bounded or filtered search do not prove global absence."
            }
            Self::List => {
                "List entries in the requested directory within the result bound, honoring ignore rules and secret exclusions. Use it to navigate; a filtered or incomplete listing does not prove a path absent."
            }
            Self::Read => {
                "Read a file or a bounded line range, with its content observation and applicable directory guidance. Read the relevant region before editing. An explicit missing-path result observes that exact path absent; a search with no matches does not. Respect truncation and exclusions."
            }
        }
    }

    /// The JSON Schema of the tool's arguments, whose bounds and defaults
    /// [`ReadTool::validate`] applies.
    #[must_use]
    pub fn parameters(self) -> JsonObject {
        let path = |description: &str| {
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_PATH_CHARS,
                "description": description,
            })
        };
        let (properties, required): (Value, &[&str]) = match self {
            Self::Grep => (
                json!({
                    "pattern": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_PATTERN_CHARS,
                        "description": "A regular expression matched against each line.",
                    },
                    "path": path("A file or directory relative to the repository root; defaults to the root."),
                    "ignore_case": {
                        "type": "boolean",
                        "description": "Match without regard to case; defaults to false.",
                    },
                }),
                &["pattern"],
            ),
            Self::List => (
                json!({
                    "path": path("A directory relative to the repository root; defaults to the root."),
                }),
                &[],
            ),
            Self::Read => (
                json!({
                    "path": path("A file relative to the repository root."),
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": u32::MAX,
                        "description": "The first line to read, from 1; defaults to 1.",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LINES,
                        "description": format!("The most lines to read; defaults to {MAX_LINES}."),
                    },
                }),
                &["path"],
            ),
        };
        let mut schema = JsonObject::new();
        schema.insert("type".to_owned(), Value::from("object"));
        schema.insert("properties".to_owned(), properties);
        if !required.is_empty() {
            schema.insert("required".to_owned(), Value::from(required));
        }
        schema.insert("additionalProperties".to_owned(), Value::Bool(false));
        schema
    }

    /// The longest one call may run before it is stopped.
    #[must_use]
    pub const fn timeout(self) -> Duration {
        match self {
            Self::Grep => Duration::from_secs(60),
            Self::List | Self::Read => Duration::from_secs(30),
        }
    }

    /// The definition a request carries.
    #[must_use]
    pub fn spec(self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_owned(),
            description: self.description().to_owned(),
            parameters: self.parameters(),
        }
    }

    /// Checks `args` against the tool's schema, applying its defaults; pure,
    /// so nothing is opened or looked up.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidArguments`] when a required field is missing, a field
    /// is unknown or has the wrong type, or a value is out of bounds.
    pub fn validate(self, args: &JsonObject) -> Result<ReadCall, InvalidArguments> {
        match self {
            Self::Grep => GrepArgs::validate(args).map(ReadCall::Grep),
            Self::List => ListArgs::validate(args).map(ReadCall::List),
            Self::Read => ReadArgs::validate(args).map(ReadCall::Read),
        }
    }
}

#[cfg(test)]
mod tests;
