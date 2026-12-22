//! Tool schemas, their validators and the file tools. Admission, permission
//! records and dispatch belong to the session; the schema validators neither
//! open a path nor decide a permission.

mod apply;
mod arguments;
pub mod command;
mod delegate;
mod files;
pub mod mcp;
mod output;
mod read_output;
mod shell;
mod stop;
mod stop_command;
mod todo;
pub mod web_fetch;
mod write;

use std::time::Duration;

use serde_json::{Value, json};

use crate::provider::ToolSpec;
use crate::record::JsonObject;
pub use apply::WriteFailure;
pub(crate) use apply::{apply_edit, changed_since_read, describe, not_read};
pub(crate) use arguments::Problem;
pub use arguments::{
    GlobArgs, GrepArgs, InvalidArguments, ListArgs, MAX_LINES, MAX_PATH_CHARS, MAX_PATTERN_CHARS,
    ReadArgs, ReadCall,
};
pub use delegate::DelegateArgs;
pub(crate) use files::CHANGED;
pub use files::{Change, FileTools, ReadFailure};
pub(crate) use output::{CommandOutput, OutputCollector, SHOWN_BYTES};
pub use read_output::ReadOutputArgs;
pub use shell::{DEFAULT_TIMEOUT_S, MAX_TIMEOUT_S, ShellCall};
pub use stop::{Stop, Stopped};
pub use stop_command::StopCommandArgs;
pub use todo::{TodoArgs, TodoStatus};
pub use web_fetch::WebFetchArgs;
pub use write::{
    EditArgs, MAX_EDIT_BYTES, MAX_EDIT_STRING_BYTES, MAX_WRITE_CONTENT_BYTES, WriteArgs, WriteCall,
    WriteTool,
};

/// A read tool this build defines, in the order a turn offers them: by the
/// UTF-8 bytes of their names.
#[expect(missing_docs, reason = "each variant is the tool its name says")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadTool {
    Glob,
    Grep,
    List,
    Read,
}

impl ReadTool {
    /// Every read tool, in offering order.
    pub const ALL: [Self; 4] = [Self::Glob, Self::Grep, Self::List, Self::Read];

    /// The exact name a model calls the tool by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Glob => GlobArgs::NAME,
            Self::Grep => GrepArgs::NAME,
            Self::List => ListArgs::NAME,
            Self::Read => ReadArgs::NAME,
        }
    }

    /// What the model is told the tool does.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Glob => {
                "Find files by name pattern, such as **/*.rs or src/**/test_*.py, newest first. Skips files ignored by .gitignore and secret-excluded files."
            }
            Self::Grep => {
                "Search file contents with a regular expression, optionally narrowed by a path and a glob. Returns path:line: text for each matching line. Skips files ignored by .gitignore, binary files, files over 16 MiB and secret-excluded files."
            }
            Self::List => {
                "List the entries of one directory; directories end with /. Skips files ignored by .gitignore and secret-excluded files."
            }
            Self::Read => {
                "Read a text file, or a range of its lines, numbered from 1. Read a file before editing it."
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
        let glob = |description: &str| {
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_PATTERN_CHARS,
                "description": description,
            })
        };
        let (properties, required): (Value, &[&str]) = match self {
            Self::Glob => (
                json!({
                    "pattern": glob("A glob in .gitignore syntax, such as **/*.rs."),
                    "path": path("The directory to search, relative to the workspace or absolute; one outside the workspace asks the user first. Defaults to the workspace."),
                }),
                &["pattern"],
            ),
            Self::Grep => (
                json!({
                    "pattern": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_PATTERN_CHARS,
                        "description": "A regular expression matched against each line.",
                    },
                    "path": path("A file or directory, relative to the workspace or absolute; one outside the workspace asks the user first. Defaults to the workspace."),
                    "glob": glob("Only search files matching this glob, such as *.rs."),
                    "ignore_case": {
                        "type": "boolean",
                        "description": "Match without regard to case; defaults to false.",
                    },
                }),
                &["pattern"],
            ),
            Self::List => (
                json!({
                    "path": path("A directory, relative to the workspace or absolute; one outside the workspace asks the user first. Defaults to the workspace."),
                }),
                &[],
            ),
            Self::Read => (
                json!({
                    "path": path("A file, relative to the workspace or absolute; one outside the workspace asks the user first."),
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
            Self::Glob | Self::Grep => Duration::from_secs(60),
            Self::List | Self::Read => Duration::from_secs(30),
        }
    }

    /// What the model is told when the call reaches [`Self::timeout`].
    #[must_use]
    pub fn timed_out(self) -> String {
        let advice = match self {
            Self::Glob | Self::Grep => " Narrow the path or the pattern.",
            Self::List | Self::Read => "",
        };
        format!(
            "{} was stopped at its {}-second limit.{advice}",
            self.name(),
            self.timeout().as_secs()
        )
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
            Self::Glob => GlobArgs::validate(args).map(ReadCall::Glob),
            Self::Grep => GrepArgs::validate(args).map(ReadCall::Grep),
            Self::List => ListArgs::validate(args).map(ReadCall::List),
            Self::Read => ReadArgs::validate(args).map(ReadCall::Read),
        }
    }
}

#[cfg(test)]
mod tests;
