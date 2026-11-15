//! Bounded names cannot become flags, revision expressions, force markers or deletion refspecs.

use super::PlanError;

/// A conservative ASCII named-remote subset, excluding URLs and configuration-key separators.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct RemoteName(String);

impl RemoteName {
    /// Validates a named remote; dots, slashes and arbitrary transport text are not supported here.
    pub(crate) fn new(value: &str) -> Result<Self, PlanError> {
        if value.is_empty()
            || value.len() > 128
            || !value.as_bytes()[0].is_ascii_alphanumeric()
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        {
            return Err(PlanError::Input);
        }
        Ok(Self(value.to_owned()))
    }

    /// Borrows the validated spelling used in operands and fixed per-remote configuration keys.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A complete branch ref, without refspec syntax or revision operators.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct BranchRef(String);

impl BranchRef {
    /// Validates a bounded full `refs/heads/` spelling using a conservative Git refname subset.
    pub(crate) fn new(value: &str) -> Result<Self, PlanError> {
        let Some(branch) = value.strip_prefix("refs/heads/") else {
            return Err(PlanError::Input);
        };
        if value.len() > 1024
            || branch.is_empty()
            || branch.contains("..")
            || branch.ends_with('.')
            || !branch
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-/.".contains(&byte))
            || !branch.split('/').all(|part| {
                !part.is_empty() && !part.starts_with('.') && !part.as_bytes().ends_with(b".lock")
            })
        {
            return Err(PlanError::Input);
        }
        Ok(Self(value.to_owned()))
    }

    /// Borrows a full branch name suitable only for an operand, never a flag.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}
