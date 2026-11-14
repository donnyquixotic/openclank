//! An owned attempt transfers complete policy results or comparison-only questions across asynchronous collection without retaining source bytes or locks while the user answers.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use super::{Activity, Deferred, Question};
use crate::permissions::{CommandRules, RuleLocation, SourceKind};
use crate::record::{PermissionMode, Policy, Rule, Stored};

/// The initial durable policy and the cap subsequent permission changes must retain.
pub struct Loaded {
    pub policy: Policy,
    /// Compiled commands from the exact source pass that produced this policy.
    pub commands: CommandRules,
    pub max_mode: PermissionMode,
    pub diagnostics: Vec<Diagnostic>,
}

/// Presentation inputs are separate from authority and must be screened by the frontend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Diagnostic {
    /// The untrusted decoded key; never its ignored value.
    IgnoredProjectKey(String),
    Inactive {
        kind: SourceKind,
        location: RuleLocation,
    },
}

/// A recorded and synced answer supplies a proposal; native storage still validates every source.
pub struct GrantRequest {
    pub rule: Rule,
    pub current: Arc<Policy>,
}

/// Owned native storage drains before completion or future drop.
pub type StoreFuture = Pin<Box<dyn Future<Output = Result<Stored, SourceError>> + Send>>;

/// A caller installs the candidate and deferred consent together after durable publication.
pub struct Ready {
    pub loaded: Loaded,
    pub deferred: Option<Deferred>,
}

/// An attempt never retains source bytes, a candidate or a lock while awaiting an answer.
pub enum Attempt {
    Ready(Ready),
    Question(Question),
    /// The locked baseline acquired new loss; discard consent and recollect every source.
    Restart,
}

/// Current evidence for one attempt; the source implementation owns its fixed scope.
pub struct Request {
    pub current: Arc<Policy>,
    pub max_mode: PermissionMode,
    pub activity: Activity,
    pub acknowledged: Option<Question>,
    pub deferred: Option<Deferred>,
}

/// A source failure never authorizes installing a partial policy.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("policy source load failed: {0}")]
    Load(String),
    #[error("could not start the policy source worker: {0}")]
    Spawn(#[source] io::Error),
    #[error("the policy source worker ended without a result")]
    Lost,
    #[error("the policy source worker panicked")]
    Panicked,
}

/// One attempt; dropping it must drain any started filesystem transaction.
pub type SourceFuture = Pin<Box<dyn Future<Output = Result<Attempt, SourceError>> + Send>>;

/// Collects from fixed selected roots without waiting for user input.
///
/// An attempt returns complete candidate settings, a comparison-only question or a
/// restart. Implementations release source buffers and locks before returning a
/// question and join started filesystem work before completion or future drop.
pub trait PolicySource: Send + Sync {
    /// Starts one owned pass. The caller serves commands, rejects stale results and
    /// recollects after an answer; cancelling never rolls back completed baseline writes.
    fn attempt(&self, request: Request) -> SourceFuture;

    /// Stores a rule only after the caller synced its root always answer.
    ///
    /// The returned result proves storage or a validated decline, never policy activation.
    /// The caller must perform a fresh grant-merge load and sync its closing policy.
    fn store(&self, _request: GrantRequest) -> StoreFuture {
        Box::pin(async { Err(SourceError::Load("rule storage is unavailable".into())) })
    }
}
