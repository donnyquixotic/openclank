//! Scoped grant stores are selected from opened session records only when an answer needs merging.

use std::io;

use super::Grants;
use crate::record::{Record, Rule, Stored};

/// Selects the validated grant destination and source scope for one resumed session.
pub trait GrantStores {
    /// Inspects the root and affected session's complete opened records before selecting a store.
    /// Called once per session with unclosed answers, after child linkage and repository checks.
    /// Existing closure copies do not select a store.
    ///
    /// # Errors
    ///
    /// Returns scope or source failures that leave every affected answer pending, without a decline.
    fn for_session(&self, root: &[Record], session: &[Record]) -> io::Result<Box<dyn Grants + '_>>;
}

pub(super) struct OneStore<'a>(pub(super) &'a dyn Grants);

impl GrantStores for OneStore<'_> {
    fn for_session(&self, _: &[Record], _: &[Record]) -> io::Result<Box<dyn Grants + '_>> {
        Ok(Box::new(Self(self.0)))
    }
}

impl Grants for OneStore<'_> {
    fn store(&self, rule: &Rule) -> io::Result<Stored> {
        self.0.store(rule)
    }
}
