//! The edit tools, `edit` and `write`: their names, descriptions, argument
//! schemas and pure validators. Nothing here reads a file: whether an edit
//! applies is preparation's to find, so an empty or unchanged replacement
//! passes the schema and is classified there.

use serde_json::{Value, json};

use super::arguments::{Problem, only, path, required};
use super::{InvalidArguments, MAX_PATH_CHARS};
use crate::provider::{MAX_ARGS_BYTES, ToolSpec};
use crate::record::JsonObject;

/// The longest `old_string` or `new_string`, in UTF-8 bytes.
pub const MAX_EDIT_STRING_BYTES: usize = 64 * 1024;

/// The longest `content` of a `write`, in UTF-8 bytes: the bound a call's
/// whole argument text has when it arrives, which escaping only grows, so
/// no longer content can reach the validator.
pub const MAX_WRITE_CONTENT_BYTES: usize = MAX_ARGS_BYTES;

/// The largest file an edit or a write replaces, in bytes, and the largest
/// a read takes.
pub const MAX_EDIT_BYTES: u64 = 16 * 1024 * 1024;

/// An edit tool this build defines.
#[expect(missing_docs, reason = "each variant is the tool its name says")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WriteTool {
    Edit,
    Write,
}

impl WriteTool {
    /// Every edit tool, by the UTF-8 bytes of their names.
    pub const ALL: [Self; 2] = [Self::Edit, Self::Write];

    /// The exact name a model calls the tool by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Edit => EditArgs::NAME,
            Self::Write => WriteArgs::NAME,
        }
    }

    /// What the model is told the tool does.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Edit => {
                "Replace one exact, unique string in a file you have read. If the file changed since, the edit still applies when old_string matches exactly once. The result names what went wrong: on no_match or stale, read the file again; on ambiguous, include more of the surrounding text; malformed means old_string was empty or equal to new_string."
            }
            Self::Write => {
                "Create a file, or replace a whole file you have read that has not changed since. Prefer edit for a small change."
            }
        }
    }

    /// The JSON Schema of the tool's arguments. String bounds count UTF-8
    /// bytes, which a schema's `maxLength` cannot say, so the descriptions
    /// state them and [`WriteTool::validate`] applies them.
    #[must_use]
    pub fn parameters(self) -> JsonObject {
        let text = |description: String| json!({"type": "string", "description": description});
        let (properties, required): (Value, &[&str]) = match self {
            Self::Edit => (
                json!({
                    "path": path_schema(),
                    "old_string": text(format!(
                        "The exact text to replace, occurring once in the file; at most {MAX_EDIT_STRING_BYTES} bytes as UTF-8."
                    )),
                    "new_string": text(format!(
                        "The text that replaces it; at most {MAX_EDIT_STRING_BYTES} bytes as UTF-8."
                    )),
                }),
                &["path", "old_string", "new_string"],
            ),
            Self::Write => (
                json!({
                    "path": path_schema(),
                    "content": text(format!(
                        "The whole new contents of the file; the call's arguments, as JSON, must stay within {MAX_ARGS_BYTES} bytes."
                    )),
                }),
                &["path", "content"],
            ),
        };
        let mut schema = JsonObject::new();
        schema.insert("type".to_owned(), Value::from("object"));
        schema.insert("properties".to_owned(), properties);
        schema.insert("required".to_owned(), Value::from(required));
        schema.insert("additionalProperties".to_owned(), Value::Bool(false));
        schema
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

    /// Checks `args` against the tool's schema; pure, so nothing is opened
    /// or looked up.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidArguments`] when a field is missing, unknown, of the
    /// wrong type or over its bound.
    pub fn validate(self, args: &JsonObject) -> Result<WriteCall, InvalidArguments> {
        match self {
            Self::Edit => {
                only(args, &["path", "old_string", "new_string"])?;
                Ok(WriteCall::Edit(EditArgs {
                    path: required(path(args)?, "path")?,
                    old_string: text(args, "old_string", MAX_EDIT_STRING_BYTES)?,
                    new_string: text(args, "new_string", MAX_EDIT_STRING_BYTES)?,
                }))
            }
            Self::Write => {
                only(args, &["path", "content"])?;
                Ok(WriteCall::Write(WriteArgs {
                    path: required(path(args)?, "path")?,
                    content: text(args, "content", MAX_WRITE_CONTENT_BYTES)?,
                }))
            }
        }
    }
}

fn path_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_PATH_CHARS,
        "description": "A file, relative to the workspace or absolute; one outside the workspace asks the user first.",
    })
}

/// A required string field of at most `max_bytes`, which may be empty.
fn text(args: &JsonObject, key: &str, max_bytes: usize) -> Result<String, InvalidArguments> {
    let problem = match required(args.get(key), key)? {
        Value::String(text) if text.len() > max_bytes => Problem::Bytes(max_bytes),
        Value::String(text) => return Ok(text.clone()),
        _ => Problem::Type("a string"),
    };
    Err(InvalidArguments::new(key, problem))
}

/// A validated call of one edit tool.
#[expect(missing_docs, reason = "each variant carries its tool's arguments")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteCall {
    Edit(EditArgs),
    Write(WriteArgs),
}

impl WriteCall {
    /// The tool this call is for.
    #[must_use]
    pub const fn tool(&self) -> WriteTool {
        match self {
            Self::Edit(_) => WriteTool::Edit,
            Self::Write(_) => WriteTool::Write,
        }
    }

    /// The path as the model wrote it.
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::Edit(args) => &args.path,
            Self::Write(args) => &args.path,
        }
    }
}

/// A validated `edit`: the strings are unchecked against each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditArgs {
    path: String,
    old_string: String,
    new_string: String,
}

impl EditArgs {
    /// The tool's name.
    pub const NAME: &str = "edit";

    /// As the model wrote it, relative to the workspace.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// May be empty, which preparation classifies as malformed.
    #[must_use]
    pub fn old_string(&self) -> &str {
        &self.old_string
    }

    /// May equal [`EditArgs::old_string`], which preparation classifies as
    /// malformed.
    #[must_use]
    pub fn new_string(&self) -> &str {
        &self.new_string
    }
}

/// A validated `write`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteArgs {
    path: String,
    content: String,
}

impl WriteArgs {
    /// The tool's name.
    pub const NAME: &str = "write";

    /// As the model wrote it, relative to the workspace.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The whole new contents; may be empty.
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }
}
