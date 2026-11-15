//! NUL-framed Git config output retains every scope and origin instead of trusting an overriding value.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::{AuditError, BoundGit};

mod keys;

/// Maximum complete configuration stdout accepted by the private audit.
const MAX_CONFIG_BYTES: usize = 1024 * 1024;
/// Maximum bytes in one selected or symlink-target origin spelling.
const MAX_ORIGIN_PATH_BYTES: usize = 8192;
/// Distinct selected pathnames, including every ancestor and intermediate link target.
const MAX_ORIGIN_PATHS: usize = 4096;
/// Aggregate retained pathname bytes within one origin trace.
const MAX_ORIGIN_BYTES: usize = 1024 * 1024;
/// Maximum distinct symlink selections within one origin trace.
const MAX_ORIGIN_LINKS: usize = 40;

/// Checks every NUL-framed occurrence with its own scope, origin and unmodified value.
pub(super) fn audit(bound: &BoundGit, bytes: &[u8]) -> Result<(), AuditError> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(AuditError::TooLarge);
    }
    if bytes.is_empty() {
        return Ok(());
    }
    let body = bytes.strip_suffix(&[0]).ok_or(AuditError::Malformed)?;
    let mut fields = body.split(|byte| *byte == 0);
    while let Some(scope) = fields.next() {
        let origin = fields.next().ok_or(AuditError::Malformed)?;
        let entry = fields.next().ok_or(AuditError::Malformed)?;
        let mut parts = entry.splitn(2, |byte| *byte == b'\n');
        let key = parts.next().ok_or(AuditError::Malformed)?;
        let value = parts.next();
        let key = std::str::from_utf8(key).map_err(|_| AuditError::Malformed)?;
        if key.is_empty() || !key.contains('.') {
            return Err(AuditError::Malformed);
        }
        let scoped = match scope {
            b"local" | b"worktree" => true,
            b"global" | b"system" | b"command" => false,
            b"unknown" => return Err(AuditError::UnsupportedScope),
            _ => return Err(AuditError::Malformed),
        };
        let untrusted = untrusted_origin(bound, scope, origin)? || scoped;
        if (untrusted && keys::executable(key))
            || keys::unsafe_remote(key, value)
            || keys::automatic_transport(key)
        {
            return Err(AuditError::Key(key.to_owned()));
        }
    }
    Ok(())
}

/// Checks audited remote selection, helper overrides and URL fields Git cannot frame unambiguously.
pub(super) fn transport_values(bytes: &[u8], remote: &str) -> Result<(), AuditError> {
    let group = format!("remotes.{remote}");
    let mut configured = false;
    let body = bytes.strip_suffix(&[0]).unwrap_or_default();
    for entry in body.split(|byte| *byte == 0).skip(2).step_by(3) {
        let mut parts = entry.splitn(2, |byte| *byte == b'\n');
        let key = std::str::from_utf8(parts.next().ok_or(AuditError::Malformed)?)
            .map_err(|_| AuditError::Malformed)?;
        let value = parts.next().unwrap_or_default();
        if key.eq_ignore_ascii_case(&group) || selected_remote_field(key, remote, "vcs") {
            return Err(AuditError::Key(key.to_owned()));
        }
        if selected_remote_field(key, remote, "url") {
            if value.is_empty() {
                return Err(AuditError::MissingRemoteUrl);
            }
            configured = true;
        }
        let lower = key.to_ascii_lowercase();
        if (lower.starts_with("url.")
            || lower.starts_with("remote.")
                && matches!(lower.rsplit('.').next(), Some("url" | "pushurl")))
            && key
                .bytes()
                .chain(value.iter().copied())
                .any(|byte| byte.is_ascii_control())
        {
            return Err(AuditError::Key(key.to_owned()));
        }
    }
    if configured {
        Ok(())
    } else {
        Err(AuditError::MissingRemoteUrl)
    }
}

/// Git section/variable names ignore ASCII case; the named remote subsection does not.
fn selected_remote_field(key: &str, remote: &str, field: &str) -> bool {
    key.split_once('.').is_some_and(|(section, rest)| {
        section.eq_ignore_ascii_case("remote")
            && rest.rsplit_once('.').is_some_and(|(selected, variable)| {
                selected == remote && variable.eq_ignore_ascii_case(field)
            })
    })
}

/// Checks native input ancestors as well as the complete resolved target against repository roots.
fn untrusted_origin(bound: &BoundGit, scope: &[u8], origin: &[u8]) -> Result<bool, AuditError> {
    if let Some(path) = origin.strip_prefix(b"file:") {
        if path.is_empty() {
            return Err(AuditError::Malformed);
        }
        let path = Path::new(OsStr::from_bytes(path));
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            Path::new(bound.worktree.recorded_path()).join(path)
        };
        return trace_origin(bound, &path);
    }
    if scope == b"command" && origin == b"command line:" {
        return Ok(false);
    }
    Err(AuditError::Malformed)
}

/// Retains every intermediate native coordinate while the kernel resolves each selected pathname.
fn trace_origin(bound: &BoundGit, path: &Path) -> Result<bool, AuditError> {
    require_path_bound(path)?;
    let resolved = std::fs::canonicalize(path)?;
    if !std::fs::metadata(&resolved)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "configuration origin is not a regular file",
        )
        .into());
    }
    let mut pending = VecDeque::from([path.to_owned(), resolved]);
    let mut selected = HashSet::new();
    let mut total_bytes = 0;
    let mut links = 0;
    let mut inside = false;
    while let Some(path) = pending.pop_front() {
        require_path_bound(&path)?;
        for path in path.ancestors() {
            if !selected.insert(path.to_owned()) {
                continue;
            }
            total_bytes += path.as_os_str().as_bytes().len();
            if selected.len() > MAX_ORIGIN_PATHS || total_bytes > MAX_ORIGIN_BYTES {
                return Err(AuditError::ProvenanceLimit);
            }
            inside |= bound.contains(&lexical(path));
            let metadata = std::fs::symlink_metadata(path)?;
            if metadata.is_symlink() {
                links += 1;
                if links > MAX_ORIGIN_LINKS {
                    return Err(AuditError::ProvenanceLimit);
                }
                let target = path
                    .parent()
                    .ok_or(AuditError::Malformed)?
                    .join(std::fs::read_link(path)?);
                require_path_bound(&target)?;
                pending.push_back(target);
            } else if metadata.is_dir() {
                let directory = crate::filesystem::identity::DirectoryIdentity::open(path)?;
                inside |= bound.contains(Path::new(directory.recorded_path()));
                directory.recheck()?;
            } else if !metadata.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "configuration origin cannot be verified",
                )
                .into());
            }
        }
    }
    Ok(inside)
}

/// Refuses path expansion before an over-bound spelling enters the traversal queue.
fn require_path_bound(path: &Path) -> Result<(), AuditError> {
    if path.as_os_str().as_bytes().len() > MAX_ORIGIN_PATH_BYTES {
        Err(AuditError::ProvenanceLimit)
    } else {
        Ok(())
    }
}

/// Normalizes an absolute origin spelling without following its links.
fn lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Normal(_) | Component::Prefix(_) => {
                result.push(component.as_os_str());
            }
        }
    }
    result
}
