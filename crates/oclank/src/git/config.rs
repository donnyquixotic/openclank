//! NUL-framed Git config output retains every scope and origin instead of trusting an overriding value.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::{AuditError, BoundGit};

mod keys;

/// Maximum complete configuration stdout accepted by the private audit.
const MAX_CONFIG_BYTES: usize = 1024 * 1024;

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
        if (untrusted && keys::executable(key)) || keys::unsafe_remote(key, value) {
            return Err(AuditError::Key(key.to_owned()));
        }
    }
    Ok(())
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
        let mut selected_inside = false;
        for ancestor in path.parent().ok_or(AuditError::Malformed)?.ancestors() {
            let selected = crate::filesystem::identity::DirectoryIdentity::open(ancestor)?;
            selected_inside |= bound.contains(Path::new(selected.recorded_path()));
            selected.recheck()?;
        }
        let resolved = std::fs::canonicalize(&path)?;
        let parent = crate::filesystem::identity::DirectoryIdentity::open(
            resolved.parent().ok_or(AuditError::Malformed)?,
        )?;
        let resolved = Path::new(parent.recorded_path())
            .join(resolved.file_name().ok_or(AuditError::Malformed)?);
        parent.recheck()?;
        return Ok(selected_inside || bound.contains(&lexical(&path)) || bound.contains(&resolved));
    }
    if scope == b"command" && origin == b"command line:" {
        return Ok(false);
    }
    Err(AuditError::Malformed)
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
