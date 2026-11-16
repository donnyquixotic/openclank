//! Fixed native Git queries use private exact bytes and detached ownership; record publication
//! and current-policy admission remain caller invariants, never inferred from output bytes.

use std::borrow::Cow;
use std::path::Path;

use oclank_core::record::{ContentHash, ProcessIdentity};
use oclank_core::tools::Stop;

use super::RemotePlan;
use crate::command::PreparedCommand;
use crate::command::client::{self, Account};
use crate::command::transport::{SandboxSpec, Started, Terminal};
use crate::git::environment::RemoteEnvironment;
use crate::git::plan::Operation;
use crate::git::plan::transport::{Direction, EffectiveUrls, FileRemotes, UrlQuery};

mod output;

/// Native preparation and execution failures retain no protocol output or parsed values.
#[derive(Debug, thiserror::Error)]
enum QueryError {
    #[error("Git query binding changed")]
    Binding,
    #[error("Git query environment could not be prepared")]
    Environment,
    #[error("Git query command could not be prepared")]
    Command,
    #[error("Git query output is incomplete or invalid")]
    Output,
    #[error("Git configuration audit refused the query")]
    Audit,
    #[error(transparent)]
    Native(#[from] client::Failure),
}

enum Kind<'plan> {
    Config,
    Urls(UrlQuery<'plan>),
}

/// One fixed invocation retains its native words, environment and original parent plan.
struct Query<'plan, 'inputs> {
    plan: &'plan RemotePlan<'inputs>,
    command: PreparedCommand,
    environment: RemoteEnvironment,
    kind: Kind<'plan>,
}

/// Private native evidence is unavailable to Core or replay and is not a durable observation.
struct NativeQuery<'plan, 'inputs> {
    query: Query<'plan, 'inputs>,
    released: output::Released,
}

impl<'plan, 'inputs> Query<'plan, 'inputs> {
    /// Prepares only the bootstrap audit builder on the original held native inputs.
    ///
    /// # Errors
    /// Refuses changed binding, invalid native words or unencodable environment metadata.
    fn config(plan: &'plan RemotePlan<'inputs>) -> Result<Self, QueryError> {
        let arguments = plan
            .bound
            .audit_arguments()
            .map_err(|_| QueryError::Binding)?;
        Self::prepare(
            plan,
            Kind::Config,
            arguments,
            plan.environment
                .query()
                .map_err(|_| QueryError::Environment)?,
        )
    }

    fn prepare(
        plan: &'plan RemotePlan<'inputs>,
        kind: Kind<'plan>,
        arguments: Vec<std::ffi::OsString>,
        environment: RemoteEnvironment,
    ) -> Result<Self, QueryError> {
        let mut words = vec![plan.selected.executable().argv()[0].clone()];
        for word in arguments {
            words.push(word.into_string().map_err(|_| QueryError::Command)?);
        }
        let command = plan
            .selected
            .with_arguments(words, plan.binding)
            .map_err(|_| QueryError::Command)?;
        plan.bound.recheck().map_err(|_| QueryError::Binding)?;
        Ok(Self {
            plan,
            command,
            environment,
            kind,
        })
    }

    /// Rechecks held roots and borrows the exact native query environment and fixed timeout.
    ///
    /// # Errors
    /// Refuses a changed held root.
    fn specification(&self) -> Result<SandboxSpec<'_>, QueryError> {
        self.plan.bound.recheck().map_err(|_| QueryError::Binding)?;
        let executable = self.command.executable();
        Ok(SandboxSpec {
            lookup: Cow::Borrowed(executable.lookup()),
            argv: Cow::Borrowed(executable.argv()),
            cwd: Cow::Borrowed(self.plan.bound.worktree.recorded_path()),
            environment: Cow::Borrowed(self.environment.variables()),
            timeout_ms: 10_000,
            terminal: Terminal::Detached,
            engine_pid: std::process::id(),
        })
    }

    /// Runs after a matching intent is synced; the start hook acknowledges durable process identity.
    /// This native account supplies no durable observation or permission for another process.
    ///
    /// # Errors
    /// Refuses changed roots, pre-spawn stopping, rejected process acknowledgement or failed reap.
    fn run(
        self,
        self_exe: &Path,
        stop: &Stop,
        spawned: impl FnOnce(),
        started: impl FnMut(ProcessIdentity, Started) -> bool,
    ) -> Result<NativeQuery<'plan, 'inputs>, QueryError> {
        let limit = match self.kind {
            Kind::Config => output::Limit::Config,
            Kind::Urls(_) => output::Limit::Urls,
        };
        let released = client::run_collecting(
            self_exe,
            &self.specification()?,
            stop,
            output::Collector::new(limit),
            spawned,
            started,
        )?;
        Ok(NativeQuery {
            query: self,
            released,
        })
    }

    /// Hashes the exact fixed query map, including the lazy-fetch guard.
    const fn env_policy(&self) -> &ContentHash {
        self.environment.hash()
    }
}

impl<'plan, 'inputs> NativeQuery<'plan, 'inputs> {
    /// Prepares the URL query only after this config account's outcome has been durably published.
    /// Audit refusal grants no later query, even when the process itself exited successfully.
    ///
    /// # Errors
    /// Refuses incomplete config evidence, audit failure, changed binding or invalid native words.
    fn into_url_query(self) -> Result<Query<'plan, 'inputs>, QueryError> {
        if !matches!(self.query.kind, Kind::Config) {
            return Err(QueryError::Output);
        }
        let bytes = self.released.stdout().ok_or(QueryError::Output)?;
        let plan = self.query.plan;
        plan.bound
            .audit_output(bytes)
            .map_err(|_| QueryError::Audit)?;
        let direction = match plan.operation {
            Operation::Push { .. } => Direction::Push,
            Operation::Fetch(_) | Operation::Pull { .. } => Direction::Fetch,
            Operation::Status => return Err(QueryError::Command),
        };
        let remote = plan.operation.remote().ok_or(QueryError::Command)?;
        let query =
            UrlQuery::new(&plan.bound, remote, direction, bytes).map_err(|_| QueryError::Audit)?;
        let arguments = query.arguments().map_err(|_| QueryError::Binding)?;
        Query::prepare(plan, Kind::Urls(query), arguments, self.query.environment)
    }

    /// Parses complete original URLs after durable outcome publication; raw bytes are then dropped.
    ///
    /// # Errors
    /// Refuses non-URL queries, incomplete output or unsupported URL lists.
    fn into_urls(self, file_remotes: FileRemotes) -> Result<EffectiveUrls, QueryError> {
        let Kind::Urls(query) = self.query.kind else {
            return Err(QueryError::Output);
        };
        query
            .parse(
                self.released.stdout().ok_or(QueryError::Output)?,
                file_remotes,
            )
            .map_err(|_| QueryError::Output)
    }

    /// Formats fixed withholding text and counts without disclosing any protocol content.
    fn notice(&self) -> String {
        let label = match self.query.kind {
            Kind::Config => "configuration",
            Kind::Urls(_) => "remote URL",
        };
        let count = |count: output::Count| {
            if count.lower_bound {
                format!("at least {}", count.bytes)
            } else {
                count.bytes.to_string()
            }
        };
        let mut notice = format!(
            "Internal Git {label} check supplied {} stdout bytes and {} stderr bytes; contents were not recorded.",
            count(self.released.counts[0]),
            count(self.released.counts[1])
        );
        if self.released.overflow {
            notice.push_str(" Output exceeded its private bound.");
        }
        if matches!(&self.released.account, Account::Lost { .. })
            || matches!(&self.released.account, Account::Report { report, .. } if report.ownership == oclank_core::record::Ownership::Unknown)
        {
            notice.push_str(" The internal Git check may still have effects; ownership requires acknowledgement or a verdict.");
        }
        notice
    }
}

#[cfg(test)]
pub(super) mod tests;
