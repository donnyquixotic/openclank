//! Policy list budgets include every effective configured exclusion without rewriting history.

use std::io::{self, Write};

use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize, de};

use super::{ConfigSource, GrantDecline, PermissionMode, Policy, Rule, SandboxState, SessionSeq};
use crate::permissions::SecretExclusions;

/// Maximum combined JSON bytes in the four policy arrays, including their framing.
pub const MAX_POLICY_LIST_BYTES: usize = 192 * 1024;

/// A policy's encoded arrays exceed their reserved record space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("policy lists exceed {MAX_POLICY_LIST_BYTES} encoded bytes")]
pub struct PolicyTooLarge;

struct Budget(usize);

impl Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Budget {
    fn charge(&mut self, value: &impl Serialize) -> Result<(), PolicyTooLarge> {
        serde_json::to_writer(self, value).map_err(|_| PolicyTooLarge)
    }
}

impl Policy {
    /// Checks the encoded list budget without allocating their serialized contents.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyTooLarge`] before publication when the four arrays do not fit.
    pub fn validate_size(&self) -> Result<(), PolicyTooLarge> {
        let mut budget = Budget(MAX_POLICY_LIST_BYTES);
        budget.charge(&self.rules)?;
        budget.charge(&self.deny_rules)?;
        budget.charge(&self.protected_paths)?;
        if let Some(exclusions) = &self.secret_exclusions {
            budget.charge(exclusions)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Fields {
    #[serde(deserialize_with = "super::decode::string")]
    mode: PermissionMode,
    #[serde(default, deserialize_with = "optional_mode")]
    lowered_from: Option<PermissionMode>,
    rules: Vec<Rule>,
    deny_rules: Vec<Rule>,
    protected_paths: Vec<String>,
    #[serde(default, deserialize_with = "super::present_value")]
    secret_exclusions: Option<SecretExclusions>,
    #[serde(deserialize_with = "super::decode::object")]
    sandbox: SandboxState,
    no_sandbox_flag: bool,
    #[serde(deserialize_with = "super::decode::string")]
    source: ConfigSource,
    from_answer: Option<SessionSeq>,
    #[serde(default)]
    declined: Option<GrantDecline>,
}

fn optional_mode<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PermissionMode>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|mode| PermissionMode::deserialize(mode.into_deserializer()))
        .transpose()
}

impl<'de> Deserialize<'de> for Policy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields: Fields = super::decode::object(deserializer)?;
        let policy = Self {
            mode: fields.mode,
            lowered_from: fields.lowered_from,
            rules: fields.rules,
            deny_rules: fields.deny_rules,
            protected_paths: fields.protected_paths,
            secret_exclusions: fields.secret_exclusions,
            sandbox: fields.sandbox,
            no_sandbox_flag: fields.no_sandbox_flag,
            source: fields.source,
            from_answer: fields.from_answer,
            declined: fields.declined,
        };
        policy.validate_size().map_err(de::Error::custom)?;
        Ok(policy)
    }
}

#[cfg(test)]
mod tests;
