//! The `shell` tool's arguments: the command text a shell runs and its
//! timeout.

use std::time::Duration;

use serde_json::{Value, json};

use super::InvalidArguments;
use crate::provider::ToolSpec;
use crate::record::JsonObject;

/// How long a command runs, in seconds, when nothing says otherwise.
pub const DEFAULT_TIMEOUT_S: u64 = 120;
const MAX_TIMEOUT_S: u64 = 600;

/// A validated `shell` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCall {
    command: String,
    timeout_s: u64,
}

impl ShellCall {
    /// A call running `command` for at most `timeout_s` seconds.
    #[must_use]
    pub const fn new(command: String, timeout_s: u64) -> Self {
        Self { command, timeout_s }
    }

    /// Checks the arguments against the schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, an empty command or one holding NUL, and a
    /// timeout outside 1 to 600 seconds.
    pub fn validate(fields: &JsonObject) -> Result<Self, InvalidArguments> {
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "command" | "timeout_s"))
        {
            return Err(InvalidArguments);
        }
        let command = fields
            .get("command")
            .and_then(Value::as_str)
            .filter(|command| !command.trim().is_empty() && !command.contains('\0'))
            .ok_or(InvalidArguments)?;
        let timeout_s = fields
            .get("timeout_s")
            .map_or(Ok(DEFAULT_TIMEOUT_S), |value| {
                value
                    .as_u64()
                    .filter(|seconds| (1..=MAX_TIMEOUT_S).contains(seconds))
                    .ok_or(InvalidArguments)
            })?;
        Ok(Self::new(command.to_owned(), timeout_s))
    }

    /// The command text, as the model wrote it.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// How long the command may run, two minutes unless the call says.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_s)
    }

    /// The tool's definition.
    pub(crate) fn spec() -> ToolSpec {
        let mut parameters = JsonObject::new();
        parameters.insert("type".into(), json!("object"));
        parameters.insert(
            "properties".into(),
            json!({
                "command": {
                    "type": "string",
                    "minLength": 1,
                    "description": "The command, as you would type it in bash."
                },
                "timeout_s": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TIMEOUT_S,
                    "description": "Seconds before the command is stopped; defaults to 120."
                }
            }),
        );
        parameters.insert("required".into(), json!(["command"]));
        parameters.insert("additionalProperties".into(), json!(false));
        ToolSpec {
            name: "shell".into(),
            description: "Run a command with bash in the workspace and return its exit status and output. Read-only commands run at once; others may ask the user first. Each call starts a fresh shell, so chain dependent steps with &&. Never rerun a command to recover output you already have.".into(),
            parameters,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(value: &Value) -> Result<ShellCall, InvalidArguments> {
        ShellCall::validate(value.as_object().unwrap())
    }

    #[test]
    fn a_command_and_an_optional_timeout_are_accepted() {
        let call = validate(&json!({"command": "cargo test 2>&1 | tail"})).unwrap();
        assert_eq!(call.command(), "cargo test 2>&1 | tail");
        assert_eq!(call.timeout(), Duration::from_secs(120));
        let call = validate(&json!({"command": "ls", "timeout_s": 600})).unwrap();
        assert_eq!(call.timeout(), Duration::from_secs(600));
    }

    #[test]
    fn invalid_arguments_are_refused() {
        for value in [
            json!({}),
            json!({"command": " "}),
            json!({"command": "a\u{0}b"}),
            json!({"command": 1}),
            json!({"command": "ls", "timeout_s": 0}),
            json!({"command": "ls", "timeout_s": 601}),
            json!({"command": "ls", "cwd": "/"}),
            json!({"argv": ["ls"]}),
        ] {
            assert_eq!(validate(&value), Err(InvalidArguments), "{value}");
        }
    }
}
