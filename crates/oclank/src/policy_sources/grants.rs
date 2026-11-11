//! Pending-grant stores validate root and affected-session scope before selecting repository sources.

use std::io;
use std::path::Path;

use oclank_core::permissions::SecretExclusions;
use oclank_core::record::{
    GrantStores, Grants, PermissionMode, Record, RecordBody, Rule, SandboxState, Stored,
};
use oclank_core::redact::Redactor;

use super::resume_scope::{ResumedScope, ScopeFailure};
use super::transaction::update::{self, Budget};
use crate::repository::Binding;

/// Construction performs no discovery or source access, so record-only copies remain independent.
pub(crate) struct Stores<'a> {
    pub(crate) data: &'a Path,
    pub(crate) redactor: &'a Redactor,
    pub(crate) mode: PermissionMode,
    pub(crate) sandbox: &'a SandboxState,
}

impl GrantStores for Stores<'_> {
    fn for_session(&self, root: &[Record], session: &[Record]) -> io::Result<Box<dyn Grants + '_>> {
        let root_scope =
            ResumedScope::discover(root, self.data, self.redactor).map_err(scope_error)?;
        let selected = if std::ptr::eq(root, session) {
            root_scope
        } else {
            let child =
                ResumedScope::discover(session, self.data, self.redactor).map_err(scope_error)?;
            if !child.shares_repository(&root_scope) {
                return Err(scope_error(ScopeFailure::Mismatch));
            }
            child
        };
        let held = root
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::Policy(policy) => {
                    Some(policy.secret_exclusions.clone().unwrap_or_default())
                }
                _ => None,
            })
            .unwrap_or_default();
        Ok(Box::new(Scoped {
            data: self.data,
            redactor: self.redactor,
            mode: self.mode,
            sandbox: self.sandbox,
            binding: selected.binding,
            held,
        }))
    }
}

struct Scoped<'a> {
    data: &'a Path,
    redactor: &'a Redactor,
    mode: PermissionMode,
    sandbox: &'a SandboxState,
    binding: Binding,
    held: SecretExclusions,
}

impl Grants for Scoped<'_> {
    fn store(&self, rule: &Rule) -> io::Result<Stored> {
        let scope = self
            .binding
            .sources()
            .ok_or_else(|| scope_error(ScopeFailure::Mismatch))?;
        update::store_rule(
            self.data,
            &scope,
            rule,
            self.redactor,
            &Budget {
                mode: self.mode,
                sandbox: self.sandbox,
                held_exclusions: &self.held,
            },
        )
        .map_err(io::Error::other)
    }
}

fn scope_error(error: ScopeFailure) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, error)
}

#[cfg(test)]
#[cfg(unix)]
mod tests;

#[cfg(test)]
#[cfg(not(unix))]
mod unsupported;
