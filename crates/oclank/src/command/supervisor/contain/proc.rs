//! Reads procfs parent identities, distinguishing failed observations from disappeared entries.

use std::fs;
use std::path::Path;

use super::{ContainmentError, Instant, Pid, check_deadline};

/// Finds positive direct-child PIDs without reaping them.
pub(super) fn children(
    root: &Path,
    supervisor: Pid,
    deadline: Instant,
    now: impl Fn() -> Instant,
) -> Result<Vec<Pid>, ContainmentError> {
    read_children(root, supervisor, deadline, now, |path| {
        fs::read_to_string(path)
    })
}

/// Combines directory traversal with one supplied stat reader.
pub(super) fn read_children(
    root: &Path,
    supervisor: Pid,
    deadline: Instant,
    now: impl Fn() -> Instant,
    read: impl Fn(&Path) -> std::io::Result<String>,
) -> Result<Vec<Pid>, ContainmentError> {
    check_deadline(now(), deadline)?;
    let entries = fs::read_dir(root).map_err(|error| ContainmentError::Proc(error.kind()))?;
    let mut children = Vec::new();
    for entry in entries {
        check_deadline(now(), deadline)?;
        let entry = entry.map_err(|error| ContainmentError::Proc(error.kind()))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            .filter(|pid| *pid > 0)
            .map(Pid::from_raw)
        else {
            continue;
        };
        let stat = match read(&entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            }
            Err(error) => return Err(ContainmentError::Proc(error.kind())),
        };
        if parent(&stat, pid)? == supervisor {
            children.push(pid);
        }
    }
    check_deadline(now(), deadline)?;
    Ok(children)
}

/// Validates the PID header and the state/PPID prefix after the complete comm field.
pub(super) fn parent(stat: &str, expected: Pid) -> Result<Pid, ContainmentError> {
    let invalid = || ContainmentError::InvalidStat;
    let (head, tail) = stat.rsplit_once(") ").ok_or_else(invalid)?;
    let (pid, _) = head.split_once(" (").ok_or_else(invalid)?;
    if pid.parse::<i32>().map_err(|_| invalid())? != expected.as_raw() {
        return Err(invalid());
    }
    let mut fields = tail.split_ascii_whitespace();
    let state = fields.next().ok_or_else(invalid)?;
    if state.len() != 1 || !state.as_bytes()[0].is_ascii_alphabetic() {
        return Err(invalid());
    }
    let parent = fields
        .next()
        .ok_or_else(invalid)?
        .parse::<i32>()
        .map_err(|_| invalid())?;
    if parent < 0 {
        return Err(invalid());
    }
    Ok(Pid::from_raw(parent))
}
