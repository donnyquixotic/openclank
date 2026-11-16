//! Private structured status/fetch/pull/push descriptions preserve held roots and fixed safety
//! options. They authorize no process: complete current audits, transport preflight, consent,
//! environment control and the final launch boundary remain separate integration obligations.
//! These builders do not constrain server-initiated transports and cannot authorize execution.

use std::ffi::OsString;
use std::path::Path;

use super::{AuditError, BoundGit};
use crate::filesystem::identity::DirectoryIdentity;

pub(crate) mod input;
pub(crate) mod transport;

use input::{BranchRef, RemoteName};
use transport::FileRemotes;

/// Why a private command description or effective-URL response cannot be represented safely.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PlanError {
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error("Git command operand is outside the supported structured subset")]
    Input,
    #[error("Git requires a held empty hooks directory outside the repository")]
    Hooks,
    #[error("Git effective URL output is incomplete, ambiguous or over its bounds")]
    UrlOutput,
    #[error("Git remote uses an unsupported or unauthorized transport")]
    Transport,
}

/// Execution classification; even a read remains unconfined for durable recovery purposes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Class {
    Read,
    Privileged,
}

/// The currently supported operations; other Git subcommands have no arbitrary-argv escape hatch.
pub(crate) enum Operation<'a> {
    Status,
    Fetch(&'a RemoteName),
    Pull {
        remote: &'a RemoteName,
        branch: &'a BranchRef,
    },
    Push {
        remote: &'a RemoteName,
        local: &'a BranchRef,
        destination: &'a BranchRef,
    },
}

impl Operation<'_> {
    /// Names the execution route this description requires, without granting it.
    pub(crate) const fn class(&self) -> Class {
        match self {
            Self::Status => Class::Read,
            Self::Fetch(_) | Self::Pull { .. } | Self::Push { .. } => Class::Privileged,
        }
    }

    /// Returns the named remote whose effective transport must be preflighted separately.
    pub(super) const fn remote(&self) -> Option<&RemoteName> {
        match self {
            Self::Status => None,
            Self::Fetch(remote) | Self::Pull { remote, .. } | Self::Push { remote, .. } => {
                Some(remote)
            }
        }
    }
}

/// Produces bound argv only, with hooks disabled and no implicit submodule traversal.
/// Requires complete stdout from a successful bound configuration query, which is audited here.
/// `hooks` must be an engine-owned directory kept empty and protected until the child exits.
/// The returned arguments do not constrain server-initiated transports or authorize execution.
pub(crate) fn arguments(
    bound: &BoundGit,
    config: &[u8],
    operation: &Operation<'_>,
    hooks: &DirectoryIdentity,
    file_remotes: FileRemotes,
) -> Result<Vec<OsString>, PlanError> {
    bound.audit_output(config)?;
    if let Some(remote) = operation.remote() {
        super::config::transport_values(config, remote.as_str())?;
    }
    let mut arguments = bound.bound_arguments()?;
    setting(&mut arguments, "submodule.recurse=false");
    empty_hooks(bound, hooks)?;
    setting(
        &mut arguments,
        &format!("core.hooksPath={}", hooks.recorded_path()),
    );
    if operation.class() == Class::Privileged {
        for value in [
            "protocol.allow=never",
            "protocol.https.allow=always",
            "protocol.ssh.allow=always",
            "protocol.ext.allow=never",
            "protocol.fd.allow=never",
            file_remotes.override_value(),
        ] {
            setting(&mut arguments, value);
        }
    }
    if let Some(remote) = operation.remote() {
        setting(
            &mut arguments,
            &format!("remote.{}.mirror=false", remote.as_str()),
        );
    }
    operation_arguments(operation, &mut arguments);
    Ok(arguments)
}

/// Appends only engine-selected switches and validated positional operands.
fn operation_arguments(operation: &Operation<'_>, arguments: &mut Vec<OsString>) {
    match operation {
        Operation::Status => {
            arguments.extend(["status", "--ignore-submodules=all"].map(Into::into));
        }
        Operation::Fetch(remote) | Operation::Pull { remote, .. } => {
            for value in ["fetch.prune=false", "fetch.pruneTags=false"] {
                setting(arguments, value);
            }
            for key in ["prune", "pruneTags"] {
                setting(
                    arguments,
                    &format!("remote.{}.{key}=false", remote.as_str()),
                );
            }
            let command = if matches!(operation, Operation::Fetch(_)) {
                "fetch"
            } else {
                "pull"
            };
            arguments.extend(
                [command, "--recurse-submodules=no", "--", remote.as_str()].map(Into::into),
            );
            if let Operation::Pull { branch, .. } = operation {
                arguments.push(branch.as_str().into());
            }
        }
        Operation::Push {
            remote,
            local,
            destination,
        } => {
            setting(arguments, "push.followTags=false");
            arguments.extend(
                [
                    "push",
                    "--recurse-submodules=no",
                    "--no-follow-tags",
                    "--",
                    remote.as_str(),
                ]
                .map(Into::into),
            );
            arguments.push(format!("{}:{}", local.as_str(), destination.as_str()).into());
        }
    }
}

/// Adds one complete command-scope setting after every repository and user configuration scope.
fn setting(arguments: &mut Vec<OsString>, value: &str) {
    arguments.extend(["-c".into(), value.into()]);
}

/// Rechecks the original empty engine directory rather than accepting a worktree-controlled path.
pub(super) fn empty_hooks(bound: &BoundGit, hooks: &DirectoryIdentity) -> Result<(), PlanError> {
    hooks.recheck().map_err(AuditError::from)?;
    if bound.contains(Path::new(hooks.recorded_path())) {
        return Err(PlanError::Hooks);
    }
    if let Some(entry) = std::fs::read_dir(hooks.recorded_path())
        .map_err(AuditError::from)?
        .next()
    {
        entry.map_err(AuditError::from)?;
        return Err(PlanError::Hooks);
    }
    hooks.recheck().map_err(AuditError::from)?;
    Ok(())
}
