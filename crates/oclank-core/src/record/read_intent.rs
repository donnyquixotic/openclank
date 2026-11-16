//! Fixed record evidence for in-process reads; admission relationships are separate.

use super::{ContentHash, Mode, SandboxKind, ToolIntent};
use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

/// The intended contents and mode recorded before a file write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AfterImage {
    pub hash: ContentHash,
    /// `None` when the write keeps the file's permissions as they were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
}

/// A recorded execution mechanism, insufficient alone to prove confinement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadExecution {
    /// Only built-in read handlers; recovery also needs matching admission evidence.
    InProcess,
}

/// Fields reached only after the intended-state object boundary is checked.
#[derive(Deserialize)]
struct AfterFields {
    hash: ContentHash,
    #[serde(default)]
    mode: Option<Mode>,
}

/// Refuses positional sequences while retaining unknown-field compatibility.
struct AfterObject;

impl<'de> Visitor<'de> for AfterObject {
    type Value = AfterImage;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an intended file state object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let AfterFields { hash, mode } = AfterFields::deserialize(MapAccessDeserializer::new(map))?;
        Ok(AfterImage { hash, mode })
    }
}

impl<'de> Deserialize<'de> for AfterImage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(AfterObject)
    }
}

impl<'de> Deserialize<'de> for ReadExecution {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let marker = String::deserialize(deserializer)?;
        match marker.as_str() {
            "in_process" => Ok(Self::InProcess),
            _ => Err(serde::de::Error::custom("invalid read execution marker")),
        }
    }
}

impl ToolIntent {
    /// Checks fixed read fields; call, turn and permission links remain unproven.
    pub(crate) fn has_read_shape(&self) -> bool {
        match self.read_execution {
            Some(ReadExecution::InProcess) => {
                is_read_name(&self.tool)
                    && matches!(self.preimage, Some(None))
                    && self.after.is_none()
                    && self.observed_absent.is_empty()
                    && self.sandbox.applied == SandboxKind::None
                    && !self.sandbox.network
                    && self.sandbox.signals_scoped == Some(false)
                    && self.env_policy == ContentHash::of(b"{}")
                    && self.timeout_ms > 0
                    && matches!(self.child, Some(None))
                    && matches!(self.child_budget_usd, Some(None))
            }
            None => false,
        }
    }
}

#[cfg(test)]
pub(super) mod tests;

pub(super) fn is_read_name(name: &str) -> bool {
    matches!(name, "read_output" | "read" | "list" | "glob" | "grep")
}
