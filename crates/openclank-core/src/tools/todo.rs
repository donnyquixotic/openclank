//! `todo`: the model's list of steps for the task, replaced whole by each
//! call and shown to you as it changes.

use serde_json::{Value, json};

use super::InvalidArguments;
use super::arguments::{Problem, only, required};
use crate::provider::ToolSpec;
use crate::record::JsonObject;

/// The most steps a list holds.
const MAX_ITEMS: usize = 50;

/// The most characters a step's text holds.
const MAX_TEXT_CHARS: usize = 500;

/// Where a step stands.
#[expect(missing_docs, reason = "each variant is the state its name says")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

/// A validated `todo`: the whole list, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoArgs {
    items: Vec<(String, TodoStatus)>,
}

impl TodoArgs {
    /// The tool's name.
    pub const NAME: &str = "todo";

    /// Checks the arguments against the schema.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, more than 50 steps, a step whose text is
    /// empty or longer than 500 characters, and an unknown status.
    pub fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["items"])?;
        let items = match required(args.get("items"), "items")? {
            Value::Array(items) if items.len() > MAX_ITEMS => {
                return Err(InvalidArguments::new("items", Problem::Items(MAX_ITEMS)));
            }
            Value::Array(items) => items,
            _ => return Err(InvalidArguments::new("items", Problem::Type("an array"))),
        };
        let items = items
            .iter()
            .enumerate()
            .map(|(index, item)| step(index, item))
            .collect::<Result<_, _>>()?;
        Ok(Self { items })
    }

    /// Each step's text and where it stands, in order.
    #[must_use]
    pub fn steps(&self) -> &[(String, TodoStatus)] {
        &self.items
    }

    /// The list as you see it: a heading, then one line per step marked
    /// `[ ]`, `[~]` or `[x]`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = String::from("Todo");
        for (step, status) in &self.items {
            let mark = match status {
                TodoStatus::Pending => "[ ]",
                TodoStatus::InProgress => "[~]",
                TodoStatus::Done => "[x]",
            };
            text.push('\n');
            text.push_str(mark);
            text.push(' ');
            text.push_str(step);
        }
        text
    }

    /// The tool's definition.
    pub(crate) fn spec() -> ToolSpec {
        ToolSpec {
            name: Self::NAME.to_owned(),
            description: "Keep a short list of the task's steps, shown to the user. Each call replaces the whole list; mark one step in_progress while you work on it and done when it is finished.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "maxItems": MAX_ITEMS,
                        "description": "The whole list, in order.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_TEXT_CHARS,
                                    "description": "The step, in a few words.",
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"],
                                    "description": "pending, in_progress or done.",
                                },
                            },
                            "required": ["text", "status"],
                            "additionalProperties": false,
                        },
                    },
                },
                "required": ["items"],
                "additionalProperties": false,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        }
    }
}

/// The step `item` at `index` of the list, checked.
fn step(index: usize, item: &Value) -> Result<(String, TodoStatus), InvalidArguments> {
    let at = |field: &str| format!("items[{index}].{field}");
    let Value::Object(item) = item else {
        return Err(InvalidArguments::new(
            format!("items[{index}]"),
            Problem::Type("an object"),
        ));
    };
    if let Some(unknown) = item.keys().find(|key| *key != "text" && *key != "status") {
        return Err(InvalidArguments::new(at(unknown), Problem::Unknown));
    }
    let text = match required(item.get("text"), &at("text"))? {
        Value::String(text) if text.trim().is_empty() => {
            return Err(InvalidArguments::new(at("text"), Problem::Empty));
        }
        Value::String(text) if text.chars().count() > MAX_TEXT_CHARS => {
            return Err(InvalidArguments::new(
                at("text"),
                Problem::Chars(MAX_TEXT_CHARS),
            ));
        }
        Value::String(text) => text,
        _ => return Err(InvalidArguments::new(at("text"), Problem::Type("a string"))),
    };
    let status = match required(item.get("status"), &at("status"))?.as_str() {
        Some("pending") => TodoStatus::Pending,
        Some("in_progress") => TodoStatus::InProgress,
        Some("done") => TodoStatus::Done,
        _ => {
            return Err(InvalidArguments::new(
                at("status"),
                Problem::OneOf("pending, in_progress or done"),
            ));
        }
    };
    Ok((text.clone(), status))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn args(value: Value) -> JsonObject {
        match value {
            Value::Object(object) => object,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn a_list_is_validated_and_rendered_with_its_marks() {
        let todo = TodoArgs::validate(&args(json!({ "items": [
            { "text": "read the parser", "status": "done" },
            { "text": "fix the bound", "status": "in_progress" },
            { "text": "run the tests", "status": "pending" },
        ] })))
        .unwrap();
        assert_eq!(
            todo.render(),
            "Todo\n[x] read the parser\n[~] fix the bound\n[ ] run the tests"
        );
    }

    #[test]
    fn a_malformed_list_is_refused_naming_the_step_and_field() {
        let done = json!({ "text": "x", "status": "done" });
        for (bad, why) in [
            (json!({}), "`items` is required"),
            (
                json!({ "items": [{ "text": " ", "status": "done" }] }),
                "`items[0].text` must not be empty",
            ),
            (
                json!({ "items": [done, { "text": "x", "status": "maybe" }] }),
                "`items[1].status` must be one of pending, in_progress or done",
            ),
            (
                json!({ "items": [{ "text": "x", "status": "done", "extra": 1 }] }),
                "`items[0].extra` is not an argument this tool takes",
            ),
            (
                json!({ "items": [], "extra": 1 }),
                "`extra` is not an argument this tool takes",
            ),
            (json!({ "items": "x" }), "`items` must be an array"),
        ] {
            let refused = TodoArgs::validate(&args(bad.clone())).unwrap_err();
            assert_eq!(refused.to_string(), why, "{bad}");
        }
    }
}
