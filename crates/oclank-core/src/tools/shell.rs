//! Literal execution calls share bounds with script normalization before native preparation and permission checks.

use std::time::Duration;

use serde_json::{Value, json};

use super::InvalidArguments;
use crate::provider::ToolSpec;
use crate::record::JsonObject;

mod script;

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "The private script boundary is exported only for native test-support fixtures"
    )
)]
pub(crate) mod input;

pub(crate) mod request;
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Private script screening is exported only for native fixtures"
    )
)]
pub(crate) mod screening;

const MAX_WORDS: usize = 256;
const MAX_BYTES: usize = 8192;
const DEFAULT_TIMEOUT_S: u64 = 300;
const MAX_TIMEOUT_S: u64 = 3600;

/// Validated execution words and a bounded deadline, without execution permission.
#[derive(Debug, PartialEq, Eq)]
pub struct ShellCall {
    argv: Vec<String>,
    timeout_s: u64,
}

impl ShellCall {
    /// Checks the complete argv/timeout schema without resolving or executing any word.
    ///
    /// # Errors
    ///
    /// Rejects unknown fields, non-string words, an empty command, NUL, excess UTF-8 bytes
    /// or word count, and a timeout outside the integer range from 1 to 3,600 seconds.
    pub fn validate(fields: &JsonObject) -> Result<Self, InvalidArguments> {
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "argv" | "timeout_s"))
        {
            return Err(InvalidArguments);
        }
        let words = fields
            .get("argv")
            .and_then(Value::as_array)
            .ok_or(InvalidArguments)?;
        if words.is_empty() || words.len() > MAX_WORDS {
            return Err(InvalidArguments);
        }
        let mut bytes = 0usize;
        let mut argv = Vec::with_capacity(words.len());
        for word in words {
            let word = word.as_str().ok_or(InvalidArguments)?;
            bytes = bytes
                .checked_add(word.len())
                .filter(|total| *total <= MAX_BYTES)
                .ok_or(InvalidArguments)?;
            if word.contains('\0') || (argv.is_empty() && word.is_empty()) {
                return Err(InvalidArguments);
            }
            argv.push(word.to_owned());
        }
        let timeout_s = timeout(fields)?;
        Ok(Self { argv, timeout_s })
    }

    /// Borrows every execution word, including empty tail words and literal operators.
    #[must_use]
    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    /// The requested timeout, defaulting to five minutes.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_s)
    }

    /// Builds the literal-argument portion of the command definition.
    pub(crate) fn spec() -> ToolSpec {
        let mut parameters = JsonObject::new();
        parameters.insert("type".into(), json!("object"));
        parameters.insert("properties".into(), json!({
            "argv": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_WORDS,
                "items": {"type": "string", "maxLength": MAX_BYTES, "pattern": "^[^\\u0000]*$"},
                "description": "Literal words: argv[0] must be nonempty; all words together contain at most 8192 decoded UTF-8 bytes and no NUL. Operators and variables are not interpreted."
            },
            "timeout_s": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_TIMEOUT_S,
                "description": "Command timeout in seconds; defaults to 300."
            }
        }));
        parameters.insert("required".into(), json!(["argv"]));
        parameters.insert("additionalProperties".into(), json!(false));
        ToolSpec {
            name: "shell".into(),
            description: "Run one command in the worktree as an argv list, with a timeout and a sanitized environment. There is no shell: no pipes, redirection, globbing or variables; run commands one at a time. A shell, a launcher such as env, timeout or xargs, and git outside status, diff, log, show, blame, ls-files and rev-parse ask every time; use timeout_s for a deadline. Build and test commands execute repository code. Inspect exit status and capture separately; never rerun an effect to recover a missing log.".into(),
            parameters,
        }
    }
}

/// Both request forms share one bounded timeout without changing execution words.
fn timeout(fields: &JsonObject) -> Result<u64, InvalidArguments> {
    fields
        .get("timeout_s")
        .map_or(Ok(DEFAULT_TIMEOUT_S), |value| {
            value
                .as_u64()
                .filter(|number| (1..=MAX_TIMEOUT_S).contains(number))
                .ok_or(InvalidArguments)
        })
}

#[cfg(test)]
mod tests;
