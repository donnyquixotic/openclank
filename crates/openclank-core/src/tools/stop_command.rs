//! The `stop_command` tool's arguments: the id of a background command the
//! same thread started.

use serde_json::json;

use super::InvalidArguments;
use super::arguments::{integer, only, required};
use crate::provider::ToolSpec;
use crate::record::JsonObject;

/// A validated `stop_command` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopCommandArgs {
    id: u32,
}

impl StopCommandArgs {
    /// The exact name a model calls the tool by.
    pub const NAME: &str = "stop_command";

    /// Checks the arguments against the schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields and a missing or non-positive id.
    pub fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["id"])?;
        Ok(Self {
            id: required(integer(args, "id", u32::MAX)?, "id")?,
        })
    }

    /// The id the `shell` call's result gave the command.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// The tool's definition.
    pub(crate) fn spec() -> ToolSpec {
        ToolSpec {
            name: Self::NAME.to_owned(),
            description: "Stop a command you started with shell's background, and what it started. The id is the one its shell result gave.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The number the shell result gave this command.",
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
