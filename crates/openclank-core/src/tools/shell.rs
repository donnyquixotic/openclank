//! The `shell` tool's arguments: the command text a shell runs, its
//! timeout, whether it runs on in the background, and whether auto
//! runs it outside the sandbox.

use std::time::Duration;

use serde_json::{Value, json};

use super::InvalidArguments;
use super::arguments::{Problem, only, required};
use super::command::Shell;
use crate::provider::ToolSpec;
use crate::record::JsonObject;

/// How long a command runs, in seconds, when nothing says otherwise.
pub const DEFAULT_TIMEOUT_S: u64 = 120;
/// The longest a command may run, in seconds, when the call says.
pub const MAX_TIMEOUT_S: u64 = 3600;

/// The description where commands run in bash or sh, after the shell's
/// name.
const POSIX: &str = " in the workspace and return its exit status and output. Read-only commands run at once; others may ask the user first. Each call starts a fresh shell, so chain dependent steps with &&. Never rerun a command to recover output you already have. In auto mode, commands run in a sandbox: they write only the workspace and $TMPDIR, reach no network unless the user turned it on, reach no Unix socket, and can't write .git or .openclank, though the file tools still can write .openclank. A command that needs more sets outside_sandbox, as does every Git command that writes .git, such as add, commit, switch, stash or fetch. A server started in the sandbox without the network is reachable on Linux only from inside its own command, and on macOS not at all; to reach it from the next command or the user's browser, start it with outside_sandbox.";

/// The description where commands run in PowerShell 7.
const POWERSHELL: &str = "Run a command with PowerShell 7 in the workspace and return its exit status and output. Read-only commands run at once; others may ask the user first. Each call starts a fresh PowerShell without the user's profile, so chain dependent steps with &&. Never rerun a command to recover output you already have. In auto mode, commands run in a sandbox: they write only the workspace and $env:TEMP, reach no network, your machine's own included, unless the user turned it on, and can't write .git or .openclank, though the file tools still can write .openclank. A command that needs more sets outside_sandbox, as does every Git command that writes .git, such as add, commit, switch, stash or fetch. A server started in the sandbox without the network can't be reached, even from its own command; to reach it, start it with outside_sandbox.";

/// The description where commands run in Windows PowerShell 5.1.
const WINDOWS_POWERSHELL: &str = "Run a command with Windows PowerShell 5.1 in the workspace and return its exit status and output. Read-only commands run at once; others may ask the user first. Each call starts a fresh PowerShell without the user's profile. Windows PowerShell 5.1 has no && or ||, so chain dependent steps as `first; if ($?) { second }`. Never rerun a command to recover output you already have. In auto mode, commands run in a sandbox: they write only the workspace and $env:TEMP, reach no network, your machine's own included, unless the user turned it on, and can't write .git or .openclank, though the file tools still can write .openclank. A command that needs more sets outside_sandbox, as does every Git command that writes .git, such as add, commit, switch, stash or fetch. A server started in the sandbox without the network can't be reached, even from its own command; to reach it, start it with outside_sandbox.";

/// A validated `shell` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCall {
    command: String,
    timeout_s: u64,
    background: bool,
    outside_sandbox: bool,
}

impl ShellCall {
    /// The tool's name.
    pub const NAME: &str = "shell";

    /// A call running `command` for at most `timeout_s` seconds, where the
    /// mode puts it.
    #[must_use]
    pub const fn new(command: String, timeout_s: u64) -> Self {
        Self {
            command,
            timeout_s,
            background: false,
            outside_sandbox: false,
        }
    }

    /// Checks the arguments against the schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, an empty command or one holding NUL, a
    /// timeout outside 1 to 3,600 seconds, and a `background` or an
    /// `outside_sandbox` that isn't a boolean.
    pub fn validate(fields: &JsonObject) -> Result<Self, InvalidArguments> {
        only(
            fields,
            &["command", "timeout_s", "background", "outside_sandbox"],
        )?;
        let invalid = |problem| InvalidArguments::new("command", problem);
        let command = match required(fields.get("command"), "command")? {
            Value::String(command) if command.trim().is_empty() => {
                return Err(invalid(Problem::Empty));
            }
            Value::String(command) if command.contains('\0') => return Err(invalid(Problem::Nul)),
            Value::String(command) => command,
            _ => return Err(invalid(Problem::Type("a string"))),
        };
        let timeout_s = fields
            .get("timeout_s")
            .map_or(Ok(DEFAULT_TIMEOUT_S), |value| {
                value
                    .as_u64()
                    .filter(|seconds| (1..=MAX_TIMEOUT_S).contains(seconds))
                    .ok_or_else(|| {
                        InvalidArguments::new(
                            "timeout_s",
                            Problem::Range {
                                min: 1,
                                max: MAX_TIMEOUT_S,
                            },
                        )
                    })
            })?;
        let flag = |name| {
            fields.get(name).map_or(Ok(false), |value| {
                value
                    .as_bool()
                    .ok_or_else(|| InvalidArguments::new(name, Problem::Type("true or false")))
            })
        };
        Ok(Self {
            command: command.to_owned(),
            timeout_s,
            background: flag("background")?,
            outside_sandbox: flag("outside_sandbox")?,
        })
    }

    /// Whether the call returns at once while the command runs on, until
    /// it exits or is stopped; the timeout doesn't apply.
    #[must_use]
    pub const fn background(&self) -> bool {
        self.background
    }

    /// Whether the model asked auto to run this outside the sandbox.
    #[must_use]
    pub const fn outside_sandbox(&self) -> bool {
        self.outside_sandbox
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

    /// The tool's definition for commands that run in `shell`.
    pub(crate) fn spec(shell: Shell) -> ToolSpec {
        let (language, description) = match shell {
            Shell::Bash => ("bash", format!("Run a command with bash{POSIX}")),
            Shell::Sh => ("sh", format!("Run a command with sh{POSIX}")),
            Shell::PowerShell => ("PowerShell", POWERSHELL.to_owned()),
            Shell::WindowsPowerShell => ("PowerShell", WINDOWS_POWERSHELL.to_owned()),
        };
        let mut parameters = JsonObject::new();
        parameters.insert("type".into(), json!("object"));
        parameters.insert(
            "properties".into(),
            json!({
                "command": {
                    "type": "string",
                    "minLength": 1,
                    "description": format!("The command, as you would type it in {language}.")
                },
                "timeout_s": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TIMEOUT_S,
                    "description": "Seconds before the command is stopped, at most 3600; defaults to 120. Not for a background command."
                },
                "background": {
                    "type": "boolean",
                    "description": "Return at once with an id while the command runs on, for one that doesn't end by itself soon, such as a dev server or a watcher. read_output reads its output so far, stop_command stops it, and its end comes as a message when it exits by itself. It runs on after your reply, until it exits, stop_command stops it, or the session ends; one an agent starts ends with the agent's task."
                },
                "outside_sandbox": {
                    "type": "boolean",
                    "description": "In auto mode, run as the user outside the sandbox, after asking the user. Only for a command the sandbox blocks."
                }
            }),
        );
        parameters.insert("required".into(), json!(["command"]));
        parameters.insert("additionalProperties".into(), json!(false));
        ToolSpec {
            name: Self::NAME.to_owned(),
            description,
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
        let call = validate(&json!({"command": "ls", "timeout_s": 3600})).unwrap();
        assert_eq!(call.timeout(), Duration::from_secs(3600));
        assert!(!call.outside_sandbox());
        let call = validate(&json!({"command": "npm install", "outside_sandbox": true})).unwrap();
        assert!(call.outside_sandbox());
        assert!(!call.background());
        let call = validate(&json!({"command": "npm run dev", "background": true})).unwrap();
        assert!(call.background());
    }

    #[test]
    fn the_description_names_the_shell_commands_run_in() {
        for (shell, name) in [(Shell::Bash, "bash"), (Shell::Sh, "sh")] {
            let spec = ShellCall::spec(shell);
            assert!(
                spec.description
                    .starts_with(&format!("Run a command with {name} in the workspace")),
                "{}",
                spec.description
            );
            assert_eq!(
                spec.parameters["properties"]["command"]["description"],
                format!("The command, as you would type it in {name}.")
            );
        }
    }

    #[test]
    fn invalid_arguments_are_refused() {
        for (value, why) in [
            (json!({}), "`command` is required"),
            (json!({"command": " "}), "`command` must not be empty"),
            (
                json!({"command": "a\u{0}b"}),
                "`command` must not contain a NUL character",
            ),
            (json!({"command": 1}), "`command` must be a string"),
            (
                json!({"command": "ls", "timeout_s": 0}),
                "`timeout_s` must be from 1 to 3600",
            ),
            (
                json!({"command": "ls", "timeout_s": 3601}),
                "`timeout_s` must be from 1 to 3600",
            ),
            (
                json!({"command": "ls", "cwd": "/"}),
                "`cwd` is not an argument this tool takes",
            ),
            (
                json!({"command": "ls", "outside_sandbox": "yes"}),
                "`outside_sandbox` must be true or false",
            ),
            (
                json!({"command": "ls", "background": 1}),
                "`background` must be true or false",
            ),
            (
                json!({"argv": ["ls"]}),
                "`argv` is not an argument this tool takes",
            ),
        ] {
            assert_eq!(validate(&value).unwrap_err().to_string(), why, "{value}");
        }
    }
}
