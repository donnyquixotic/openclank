//! Private remote preparation retains one binding, executable and environment across complete
//! query observations. Closing validation compares original URLs and words; it grants no execution.

use std::borrow::Cow;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use super::environment::{RemoteEnvironment, RemoteEnvironmentError};
use super::plan::transport::{Direction, EffectiveUrls, FileRemotes, UrlQuery};
use super::plan::{self, Operation, PlanError};
use super::{AuditError, BoundGit};
use crate::command::transport::{SandboxSpec, Terminal};
use crate::command::{PrepareError, PreparedCommand, SearchPath};
use crate::filesystem::identity::DirectoryIdentity;
use crate::repository::Binding;

mod query;

#[cfg(test)]
pub(crate) use query::tests::native as query_fixture;

/// Reasons native remote preparation cannot retain compatible evidence.
#[derive(Debug, thiserror::Error)]
pub(super) enum RemoteError {
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error(transparent)]
    Environment(#[from] RemoteEnvironmentError),
    #[error(transparent)]
    Command(#[from] PrepareError),
    #[error("remote Git preparation requires fetch, pull or push")]
    Operation,
    #[error("Git timeout must be a nonzero whole number of milliseconds")]
    Timeout,
    #[error("Git query observations belong to another prepared invocation")]
    Observation,
    #[error("Git's original effective URL list changed")]
    UrlsChanged,
    #[error("Git's prepared command changed")]
    CommandChanged,
}

/// Held native inputs shared by one remote operation and both of its query observations.
pub(super) struct RemotePlan<'a> {
    binding: &'a Binding,
    bound: BoundGit,
    operation: Operation<'a>,
    selected: PreparedCommand,
    hooks: Arc<DirectoryIdentity>,
    environment: RemoteEnvironment,
    timeout_ms: u64,
}

/// Complete successful audit and effective-URL stdout from this plan's recorded native queries.
/// The producer must use its held executable, environment and explicitly bound query arguments.
struct Observation<'plan, 'inputs> {
    plan: &'plan RemotePlan<'inputs>,
    config: Vec<u8>,
    urls: Vec<u8>,
}

/// Exact native command facts and original URLs from the initial complete observation.
struct PreparedRemote<'plan, 'inputs> {
    plan: &'plan RemotePlan<'inputs>,
    command: PreparedCommand,
    urls: EffectiveUrls,
}

/// A consumed preparation whose closing observation preserved every original URL and command word.
struct RecheckedRemote<'plan, 'inputs>(PreparedRemote<'plan, 'inputs>);

impl<'inputs> RemotePlan<'inputs> {
    /// Selects Git once and retains fixed native inputs, without starting a query or operation.
    ///
    /// # Errors
    /// Refuses reads, invalid timeouts, incompatible bindings, unavailable Git, unsafe hooks or
    /// an authentication environment that cannot be represented exactly.
    pub(super) fn new(
        binding: &'inputs Binding,
        search: &SearchPath,
        snapshot: &[(OsString, OsString)],
        operation: Operation<'inputs>,
        hooks: Arc<DirectoryIdentity>,
        timeout: Duration,
    ) -> Result<Self, RemoteError> {
        if operation.remote().is_none() {
            return Err(RemoteError::Operation);
        }
        let timeout_ms = u64::try_from(timeout.as_millis())
            .ok()
            .filter(|value| *value != 0 && Duration::from_millis(*value) == timeout)
            .ok_or(RemoteError::Timeout)?;
        let bound = BoundGit::open(binding)?;
        plan::empty_hooks(&bound, &hooks)?;
        let selected = search.prepare_command(vec!["git".into()], binding)?;
        let environment = RemoteEnvironment::new(&bound, snapshot, search)?;
        Ok(Self {
            binding,
            bound,
            operation,
            selected,
            hooks,
            environment,
            timeout_ms,
        })
    }

    /// Consumes initial observations into exact native words and the complete original URL list.
    ///
    /// # Errors
    /// Refuses foreign observations, failed audits, invalid output, unsafe transports or native
    /// argument preparation failures.
    fn prepare(
        &self,
        observation: Observation<'_, '_>,
        file_remotes: FileRemotes,
    ) -> Result<PreparedRemote<'_, 'inputs>, RemoteError> {
        let (arguments, urls) = self.validate(observation, file_remotes)?;
        let command = self.selected.with_arguments(arguments, self.binding)?;
        self.bound.recheck()?;
        Ok(PreparedRemote {
            plan: self,
            command,
            urls,
        })
    }

    /// Audits same-plan observations and derives the exact native words and effective URLs.
    fn validate(
        &self,
        observation: Observation<'_, '_>,
        file_remotes: FileRemotes,
    ) -> Result<(Vec<String>, EffectiveUrls), RemoteError> {
        let Observation { plan, config, urls } = observation;
        if !std::ptr::eq(self, plan) {
            return Err(RemoteError::Observation);
        }
        let arguments = plan::arguments(
            &self.bound,
            &config,
            &self.operation,
            &self.hooks,
            file_remotes,
        )?;
        let remote = self.operation.remote().ok_or(RemoteError::Operation)?;
        let direction = match self.operation {
            Operation::Push { .. } => Direction::Push,
            Operation::Fetch(_) | Operation::Pull { .. } => Direction::Fetch,
            Operation::Status => return Err(RemoteError::Operation),
        };
        let urls =
            UrlQuery::new(&self.bound, remote, direction, &config)?.parse(&urls, file_remotes)?;
        let mut words = vec![self.selected.executable().argv()[0].clone()];
        for argument in arguments {
            words.push(
                argument
                    .into_string()
                    .map_err(|_| PrepareError::InvalidUtf8)?,
            );
        }
        Ok((words, urls))
    }
}

impl<'plan, 'inputs> PreparedRemote<'plan, 'inputs> {
    /// Consumes the initial evidence and audits a complete closing observation of the same plan.
    ///
    /// # Errors
    /// Refuses invalid observations, changed URLs, command words, roots or hooks.
    fn recheck(
        self,
        observation: Observation<'_, '_>,
        file_remotes: FileRemotes,
    ) -> Result<RecheckedRemote<'plan, 'inputs>, RemoteError> {
        let (words, urls) = self.plan.validate(observation, file_remotes)?;
        if urls.as_slice() != self.urls.as_slice() {
            return Err(RemoteError::UrlsChanged);
        }
        if words != self.command.executable().argv() {
            return Err(RemoteError::CommandChanged);
        }
        self.plan.bound.recheck()?;
        Ok(RecheckedRemote(self))
    }
}

impl RecheckedRemote<'_, '_> {
    /// Borrows detached native parameters with the original executable, words and environment.
    /// This is preparation evidence, not an approval or an execution permit.
    ///
    /// # Errors
    /// Refuses changed bound roots, a retargeted common directory or unsafe hooks.
    fn specification(&self) -> Result<SandboxSpec<'_>, RemoteError> {
        self.0.plan.bound.recheck()?;
        plan::empty_hooks(&self.0.plan.bound, &self.0.plan.hooks)?;
        let executable = self.0.command.executable();
        Ok(SandboxSpec {
            lookup: Cow::Borrowed(executable.lookup()),
            argv: Cow::Borrowed(executable.argv()),
            cwd: Cow::Borrowed(self.0.plan.bound.worktree.recorded_path()),
            environment: Cow::Borrowed(self.0.plan.environment.variables()),
            timeout_ms: self.0.plan.timeout_ms,
            terminal: Terminal::Detached,
            engine_pid: std::process::id(),
        })
    }
}

#[cfg(test)]
mod tests;
