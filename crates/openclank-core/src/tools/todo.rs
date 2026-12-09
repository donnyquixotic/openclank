//! `todo`: the model's list of steps for the task, replaced whole by each
//! call and shown to you as it changes.

use serde_json::{Value, json};

use super::InvalidArguments;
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
        if args.keys().any(|key| key != "items") {
            return Err(InvalidArguments);
        }
        let items = args
            .get("items")
            .and_then(Value::as_array)
            .filter(|items| items.len() <= MAX_ITEMS)
            .ok_or(InvalidArguments)?;
        let items = items
            .iter()
            .map(|item| {
                let item = item.as_object().ok_or(InvalidArguments)?;
                if item.keys().any(|key| key != "text" && key != "status") {
                    return Err(InvalidArguments);
                }
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| {
                        !text.trim().is_empty() && text.chars().count() <= MAX_TEXT_CHARS
                    })
                    .ok_or(InvalidArguments)?;
                let status = match item.get("status").and_then(Value::as_str) {
                    Some("pending") => TodoStatus::Pending,
                    Some("in_progress") => TodoStatus::InProgress,
                    Some("done") => TodoStatus::Done,
                    _ => return Err(InvalidArguments),
                };
                Ok((text.to_owned(), status))
            })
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
    fn a_malformed_list_is_refused() {
        for bad in [
            json!({}),
            json!({ "items": [{ "text": "", "status": "done" }] }),
            json!({ "items": [{ "text": "x", "status": "maybe" }] }),
            json!({ "items": [{ "text": "x", "status": "done", "extra": 1 }] }),
            json!({ "items": [], "extra": 1 }),
        ] {
            assert!(TodoArgs::validate(&args(bad.clone())).is_err(), "{bad}");
        }
    }
}
