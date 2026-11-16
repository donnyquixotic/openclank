//! Privileged remote Git receives fixed locations and a narrow projection of retained user
//! authentication inputs. This does not change shell or Git-read environments or authorize launch.

use std::collections::{BTreeMap, btree_map::Entry};
use std::ffi::OsString;
use std::path::Path;

use oclank_core::record::ContentHash;

use super::{AuditError, BoundGit};
use crate::command::SearchPath;
use crate::command::environment::{EnvironmentError, fixed_variables};

const AUTHENTICATION: &[&str] = &[
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "CURL_CA_BUNDLE",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// Construction failures carry classes without retaining user environment values.
#[derive(Debug, thiserror::Error)]
pub(super) enum RemoteEnvironmentError {
    #[error("Git environment worktree differs from the command search path")]
    Scope,
    #[error(transparent)]
    Environment(#[from] EnvironmentError),
    #[error(transparent)]
    Binding(#[from] AuditError),
}

/// One remote invocation's exact environment and its record hash, without ambient Git overrides.
pub(super) struct RemoteEnvironment {
    variables: BTreeMap<String, String>,
    hash: ContentHash,
}

impl RemoteEnvironment {
    /// Adds only the fixed lazy-fetch guard to this retained authentication projection.
    ///
    /// # Errors
    /// Returns an environment-hash encoding failure, without retaining the encoding text.
    pub(super) fn query(&self) -> Result<Self, RemoteEnvironmentError> {
        let mut variables = self.variables.clone();
        variables.insert("GIT_NO_LAZY_FETCH".into(), "1".into());
        Self::from_variables(variables)
    }

    /// Projects authentication inputs from one retained snapshot onto fixed native binding values.
    /// The caller uses this same projection for its audit, URL queries and remote operation.
    ///
    /// # Errors
    /// Refuses changed bindings, a search path for another worktree, absent, duplicate or relative
    /// HOME, non-UTF-8 or NUL-containing HOME or selected values, duplicate selected keys,
    /// or hash encoding failure.
    pub(super) fn new(
        bound: &BoundGit,
        snapshot: &[(OsString, OsString)],
        search: &SearchPath,
    ) -> Result<Self, RemoteEnvironmentError> {
        bound.recheck()?;
        if search.worktree() != Path::new(bound.worktree.recorded_path()) {
            return Err(RemoteEnvironmentError::Scope);
        }
        let mut homes = snapshot
            .iter()
            .filter(|(name, _)| name == "HOME")
            .map(|(_, value)| Path::new(value));
        let home = homes.next();
        if homes.next().is_some() {
            return Err(EnvironmentError::Duplicate.into());
        }
        let mut variables = fixed_variables(home, search)?;
        for (name, value) in snapshot {
            let Some(name) = name.to_str().filter(|name| AUTHENTICATION.contains(name)) else {
                continue;
            };
            let value = value
                .to_str()
                .filter(|value| !value.contains('\0'))
                .ok_or(EnvironmentError::Value)?;
            match variables.entry(name.to_owned()) {
                Entry::Vacant(entry) => {
                    entry.insert(value.to_owned());
                }
                Entry::Occupied(_) => return Err(EnvironmentError::Duplicate.into()),
            }
        }
        variables.extend(
            [
                ("GIT_DIR", bound.git.recorded_path()),
                ("GIT_WORK_TREE", bound.worktree.recorded_path()),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_ASKPASS", ""),
                ("SSH_ASKPASS_REQUIRE", "never"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned())),
        );
        bound.recheck()?;
        Self::from_variables(variables)
    }

    fn from_variables(variables: BTreeMap<String, String>) -> Result<Self, RemoteEnvironmentError> {
        let hash =
            ContentHash::of(&serde_json::to_vec(&variables).map_err(EnvironmentError::Encoding)?);
        Ok(Self { variables, hash })
    }

    /// Borrows exactly the map supplied to remote Git and its bound queries.
    pub(super) const fn variables(&self) -> &BTreeMap<String, String> {
        &self.variables
    }

    /// Hashes the effective map without putting user authentication values in session records.
    pub(super) const fn hash(&self) -> &ContentHash {
        &self.hash
    }
}
