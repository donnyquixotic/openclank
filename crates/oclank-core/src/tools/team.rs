//! The team tools a team's lead and teammates are offered: `send_message`,
//! and `task_add`, `task_update` and `task_list` on the team's shared list.

use serde_json::{Value, json};

use super::InvalidArguments;
use super::arguments::{integer, only, string};
use crate::provider::{MAX_ARGS_BYTES, ToolSpec};
use crate::record::{JsonObject, TaskStatus};

/// The most tasks a team's list holds, as `todo`'s.
pub const MAX_TASKS: usize = 50;

/// The most characters a task's text holds, as a `todo` step's.
const MAX_TASK_CHARS: usize = 500;

/// The most characters a teammate's name holds.
const MAX_NAME_CHARS: usize = 32;

/// The name a message to the lead goes to, which no teammate takes.
pub const LEAD: &str = "lead";

/// Whether `name` can name a teammate: 1 to 32 lowercase letters, digits
/// and hyphens, starting with a letter, and not the lead's.
#[must_use]
pub fn is_teammate_name(name: &str) -> bool {
    name.len() <= MAX_NAME_CHARS
        && name != LEAD
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A team tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamTool {
    /// `send_message`.
    SendMessage,
    /// `task_add`.
    TaskAdd,
    /// `task_list`.
    TaskList,
    /// `task_update`.
    TaskUpdate,
}

/// A validated call of a team tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamCall {
    /// A message to a teammate by name, or to [`LEAD`].
    SendMessage {
        /// Whom it goes to.
        to: String,
        /// What it says.
        message: String,
    },
    /// A task added to the list, waiting for the tasks `after` names.
    TaskAdd {
        /// What the task is.
        text: String,
        /// The ids of the tasks it waits for.
        after: Vec<u32>,
    },
    /// A change to the task `id`: its status, its owner, or both.
    TaskUpdate {
        /// The task's id.
        id: u32,
        /// Its new status, if it changes.
        status: Option<TaskStatus>,
        /// Its new owner, if it changes.
        owner: Option<String>,
    },
    /// The list and the teammates.
    TaskList,
}

impl TeamTool {
    /// Every team tool.
    pub const ALL: [Self; 4] = [
        Self::SendMessage,
        Self::TaskAdd,
        Self::TaskList,
        Self::TaskUpdate,
    ];

    /// The exact name a model calls the tool by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SendMessage => "send_message",
            Self::TaskAdd => "task_add",
            Self::TaskList => "task_list",
            Self::TaskUpdate => "task_update",
        }
    }

    /// Checks `args` against the tool's schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, a missing or empty required field, a task
    /// text over 500 characters, more ids than a list holds, an unknown
    /// status, and an update that changes nothing.
    pub fn validate(self, args: &JsonObject) -> Result<TeamCall, InvalidArguments> {
        match self {
            Self::SendMessage => {
                only(args, &["to", "message"])?;
                Ok(TeamCall::SendMessage {
                    to: string(args, "to", MAX_NAME_CHARS)?.ok_or(InvalidArguments)?,
                    message: string(args, "message", MAX_ARGS_BYTES)?.ok_or(InvalidArguments)?,
                })
            }
            Self::TaskAdd => {
                only(args, &["text", "after"])?;
                Ok(TeamCall::TaskAdd {
                    text: string(args, "text", MAX_TASK_CHARS)?.ok_or(InvalidArguments)?,
                    after: ids(args.get("after"))?,
                })
            }
            Self::TaskUpdate => {
                only(args, &["id", "status", "owner"])?;
                let status = args.get("status").map(status).transpose()?;
                let owner = string(args, "owner", MAX_NAME_CHARS)?;
                if status.is_none() && owner.is_none() {
                    return Err(InvalidArguments);
                }
                Ok(TeamCall::TaskUpdate {
                    id: integer(args, "id", u32::MAX)?.ok_or(InvalidArguments)?,
                    status,
                    owner,
                })
            }
            Self::TaskList => {
                only(args, &[])?;
                Ok(TeamCall::TaskList)
            }
        }
    }

    /// The tool's definition.
    pub(crate) fn spec(self) -> ToolSpec {
        let (description, parameters) = match self {
            Self::SendMessage => (
                "Send a message to a teammate by name, or to \"lead\". It arrives at their next step, or wakes them when idle. Say what they need to know or do; there is no broadcast.",
                json!({
                    "type": "object",
                    "properties": {
                        "to": { "type": "string", "maxLength": MAX_NAME_CHARS },
                        "message": { "type": "string" },
                    },
                    "required": ["to", "message"],
                    "additionalProperties": false,
                }),
            ),
            Self::TaskAdd => (
                "Add a task to the team's shared list. after names the ids of tasks it waits for, which must be done before anyone starts it. Returns its id.",
                json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "maxLength": MAX_TASK_CHARS },
                        "after": {
                            "type": "array",
                            "items": { "type": "integer", "minimum": 1 },
                            "maxItems": MAX_TASKS,
                        },
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                }),
            ),
            Self::TaskList => (
                "List the team's tasks with their status and owner, and the teammates with their state.",
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false,
                }),
            ),
            Self::TaskUpdate => (
                "Change a task on the team's list: its status, its owner, or both. Starting a task (in_progress) makes you its owner unless you name one; a task someone else owns, or one still waiting for others, can't be started. Giving a task to someone else tells them.",
                json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer", "minimum": 1 },
                        "status": { "enum": ["pending", "in_progress", "done"] },
                        "owner": { "type": "string", "maxLength": MAX_NAME_CHARS },
                    },
                    "required": ["id"],
                    "additionalProperties": false,
                }),
            ),
        };
        ToolSpec {
            name: self.name().to_owned(),
            description: description.to_owned(),
            parameters: parameters.as_object().cloned().unwrap_or_default(),
        }
    }
}

/// The task ids `value` lists, none when absent.
fn ids(value: Option<&Value>) -> Result<Vec<u32>, InvalidArguments> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let ids = value
        .as_array()
        .filter(|ids| ids.len() <= MAX_TASKS)
        .ok_or(InvalidArguments)?;
    ids.iter()
        .map(|id| {
            id.as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .filter(|&id| id >= 1)
                .ok_or(InvalidArguments)
        })
        .collect()
}

/// The status `value` names.
fn status(value: &Value) -> Result<TaskStatus, InvalidArguments> {
    match value.as_str() {
        Some("pending") => Ok(TaskStatus::Pending),
        Some("in_progress") => Ok(TaskStatus::InProgress),
        Some("done") => Ok(TaskStatus::Done),
        _ => Err(InvalidArguments),
    }
}
