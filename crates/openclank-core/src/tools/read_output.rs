//! `read_output`: any part of a command's or MCP tool's whole output, saved
//! beside the session's records when what the model saw of it was cut.

use serde_json::json;

use super::arguments::{integer, only, required};
use super::files::text;
use super::{InvalidArguments, MAX_LINES};
use crate::provider::ToolSpec;
use crate::record::JsonObject;
use crate::redact::Redactor;

/// A validated `read_output`: the command's id and a line range within
/// [`MAX_LINES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOutputArgs {
    /// The id the cut output's note gives: the command's record number.
    id: u32,
    offset: u32,
    limit: u32,
}

impl ReadOutputArgs {
    /// The tool's name.
    pub const NAME: &str = "read_output";

    /// Checks the arguments against the schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, a missing id, and numbers out of range.
    pub fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["id", "offset", "limit"])?;
        Ok(Self {
            id: required(integer(args, "id", u32::MAX)?, "id")?,
            offset: integer(args, "offset", u32::MAX)?.unwrap_or(1),
            limit: integer(args, "limit", MAX_LINES)?.unwrap_or(MAX_LINES),
        })
    }

    /// The command's record number.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// The saved `output`, as `read` shows a file: numbered lines of the
    /// range, within the same bounds.
    #[must_use]
    pub fn render(&self, output: &[u8], redactor: &Redactor) -> String {
        text::render(output, self.offset, self.limit, redactor)
            .unwrap_or_else(|_| "The saved output is not text.".to_owned())
    }

    /// The tool's definition.
    pub(crate) fn spec() -> ToolSpec {
        ToolSpec {
            name: Self::NAME.to_owned(),
            description: "Read any part of a command's or MCP tool's whole output, which is saved when its result was cut, or a background command's output so far. The id is the number the cut result's note or the background command's start gives; offset and limit are lines, as in read.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The number the cut result's note or the background command's start gave.",
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The first line to read, from 1; defaults to 1.",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LINES,
                        "description": "The most lines to read; defaults to 2000.",
                    },
                },
                "required": ["id"],
                "additionalProperties": false,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        }
    }
}
