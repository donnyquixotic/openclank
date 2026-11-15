//! Bound effective-URL queries check complete audited config before interpreting newline-delimited
//! Git output. They retain every push destination and grant no live transport or launch authority.
//! Configured URL lists do not bound auxiliary destinations supplied by a server response.

use std::ffi::OsString;

use super::input::RemoteName;
use super::{BoundGit, PlanError};

/// File transport is disabled unless current user rules explicitly authorize it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileRemotes {
    Forbidden,
    UserRule,
}

impl FileRemotes {
    /// Names the final command-scope override, never Git's implicit `user` allowance.
    pub(super) const fn override_value(self) -> &'static str {
        match self {
            Self::Forbidden => "protocol.file.allow=never",
            Self::UserRule => "protocol.file.allow=always",
        }
    }
}

/// Selects the effective URL family without accepting command-line option text.
#[derive(Clone, Copy)]
pub(crate) enum Direction {
    Fetch,
    Push,
}

/// A query paired with a complete config audit; it does not execute Git or bind a future launch.
pub(crate) struct UrlQuery<'a> {
    bound: &'a BoundGit,
    remote: &'a RemoteName,
    direction: Direction,
}

impl<'a> UrlQuery<'a> {
    /// Requires complete successful bound config output and rejects ambiguous URL/rewrite values.
    /// A future caller must keep the audit, effective query and actual launch on the same binding.
    pub(crate) fn new(
        bound: &'a BoundGit,
        remote: &'a RemoteName,
        direction: Direction,
        config: &[u8],
    ) -> Result<Self, PlanError> {
        bound.audit_output(config)?;
        super::super::config::transport_values(config, remote.as_str())?;
        Ok(Self {
            bound,
            remote,
            direction,
        })
    }

    /// Builds a bound query for all effective URLs, after Git applies trusted rewrite settings.
    pub(crate) fn arguments(&self) -> Result<Vec<OsString>, PlanError> {
        let mut arguments = self.bound.bound_arguments()?;
        arguments.extend(["remote", "get-url"].map(Into::into));
        if matches!(self.direction, Direction::Push) {
            arguments.push("--push".into());
        }
        arguments.extend(["--all", "--", self.remote.as_str()].map(Into::into));
        Ok(arguments)
    }

    /// Checks complete stdout from a successful query, preserving all destinations or refusing all.
    /// Sampled, failed or truncated producer results must never be supplied by the caller.
    pub(crate) fn parse(
        &self,
        stdout: &[u8],
        file_remotes: FileRemotes,
    ) -> Result<EffectiveUrls, PlanError> {
        if stdout.is_empty() || stdout.len() > 64 * 1024 {
            return Err(PlanError::UrlOutput);
        }
        let text = std::str::from_utf8(stdout).map_err(|_| PlanError::UrlOutput)?;
        let text = text.strip_suffix('\n').ok_or(PlanError::UrlOutput)?;
        let urls = text.split('\n').collect::<Vec<_>>();
        if urls.len() > 32
            || urls.iter().any(|url| {
                url.is_empty()
                    || url.len() > 8192
                    || url
                        .chars()
                        .any(|character| character.is_whitespace() || character.is_control())
            })
        {
            return Err(PlanError::UrlOutput);
        }
        if !urls.iter().all(|url| permitted(url, file_remotes)) {
            return Err(PlanError::Transport);
        }
        self.bound.recheck()?;
        Ok(EffectiveUrls(urls.into_iter().map(str::to_owned).collect()))
    }
}

/// A bounded complete configured-URL list, without authority over server-supplied destinations.
pub(crate) struct EffectiveUrls(Vec<String>);

impl EffectiveUrls {
    /// Borrows every validated effective URL rather than only the first push destination.
    pub(crate) fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// Refuses helper transports before considering the explicit local-path exception.
fn permitted(url: &str, file_remotes: FileRemotes) -> bool {
    if let Some((scheme, rest)) = url.split_once("://") {
        return match scheme {
            "https" | "ssh" => authority(rest.split('/').next().unwrap_or_default()),
            "file" => file_remotes == FileRemotes::UserRule && !rest.is_empty(),
            _ => false,
        };
    }
    if let Some((endpoint, path)) = url.split_once(':') {
        return !path.is_empty()
            && !path.starts_with(':')
            && endpoint.contains('@')
            && authority(endpoint);
    }
    file_remotes == FileRemotes::UserRule && !url.starts_with('-')
}

/// Accepts simple users and native DNS/IPv4 or bracketed IPv6 hosts, without encoded authority text.
fn authority(value: &str) -> bool {
    let host = if let Some((user, host)) = value.split_once('@') {
        if !authority_name(user) {
            return false;
        }
        host
    } else {
        value
    };
    if let Some(bracketed) = host.strip_prefix('[') {
        let Some((address, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        address.parse::<std::net::Ipv6Addr>().is_ok()
            && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(port))
    } else {
        match host.split_once(':') {
            Some((host, number)) => authority_name(host) && port(number),
            None => authority_name(host),
        }
    }
}

/// Excludes option-looking names and any byte Git might decode or interpret as shell syntax.
fn authority_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// Requires an unambiguous decimal TCP port, without signs or an empty/default-port placeholder.
fn port(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u16>().is_ok_and(|number| number != 0)
}
