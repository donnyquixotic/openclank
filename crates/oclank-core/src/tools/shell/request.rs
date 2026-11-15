//! A model request selects exactly one bounded argv or script while execution retains a separate normalized call.

use super::{InvalidArguments, JsonObject, MAX_BYTES, ShellCall, ToolSpec, json, timeout};
use std::time::Duration;

/// Original validated request facts remain bound to the durable args and approval hash.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShellInput {
    Argv(ShellCall),
    Script { source: String, timeout_s: u64 },
}

impl ShellInput {
    /// Checks shape and bounds without parsing shell syntax, opening paths or deciding permission.
    pub(crate) fn validate(fields: &JsonObject) -> Result<Self, InvalidArguments> {
        if fields.contains_key("argv") == fields.contains_key("script") {
            return Err(InvalidArguments);
        }
        if fields.contains_key("argv") {
            return ShellCall::validate(fields).map(Self::Argv);
        }
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "script" | "timeout_s"))
        {
            return Err(InvalidArguments);
        }
        let source = fields
            .get("script")
            .and_then(serde_json::Value::as_str)
            .filter(|source| {
                !source.is_empty() && source.len() <= MAX_BYTES && !source.contains('\0')
            })
            .ok_or(InvalidArguments)?;
        Ok(Self::Script {
            source: source.to_owned(),
            timeout_s: timeout(fields)?,
        })
    }

    /// Returns the requested preparation and execution bound.
    pub(crate) const fn timeout(&self) -> Duration {
        match self {
            Self::Argv(call) => call.timeout(),
            Self::Script { timeout_s, .. } => Duration::from_secs(*timeout_s),
        }
    }

    /// Presents both forms without implying support for every valid shell syntax.
    pub(crate) fn spec() -> ToolSpec {
        let mut spec = ShellCall::spec();
        spec.parameters.remove("required");
        if let Some(properties) = spec
            .parameters
            .get_mut("properties")
            .and_then(serde_json::Value::as_object_mut)
        {
            properties.insert("script".into(), json!({
                "type":"string", "minLength":1, "maxLength":MAX_BYTES, "pattern":"^[^\\u0000]*$",
                "description":"POSIX /bin/sh text. Literal simple commands become argv; supported complex text asks every time and has no Always. At most 8192 decoded UTF-8 bytes (8183 for complex text). Known redirects outside the worktree or /dev/null refuse; no session temp is available. Unsupported syntax returns a specific refusal; simplify it or use argv."
            }));
        }
        spec.parameters.insert(
            "oneOf".into(),
            json!([{"required":["argv"]},{"required":["script"]}]),
        );
        spec.description = "Run exactly one of argv (literal words) or script (bounded POSIX /bin/sh text) in the worktree, with a timeout and sanitized environment. Supported complex scripts always require fresh interactive Yes; rules and Always apply only to eligible literal commands. Redirections are limited to the worktree or /dev/null; unresolved constructs are disclosed and not sandboxed. Inspect exit status and captures separately; never rerun an effect to recover a missing log.".into();
        spec
    }
}

impl From<ShellCall> for ShellInput {
    fn from(call: ShellCall) -> Self {
        Self::Argv(call)
    }
}

#[cfg(test)]
mod tests;
