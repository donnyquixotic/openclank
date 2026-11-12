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
    read_children(root, supervisor, deadline, now, |path| fs::read(path))
}

/// Combines directory traversal with one supplied stat reader.
pub(super) fn read_children(
    root: &Path,
    supervisor: Pid,
    deadline: Instant,
    now: impl Fn() -> Instant,
    read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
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
pub(super) fn parent(stat: &[u8], expected: Pid) -> Result<Pid, ContainmentError> {
    let invalid = || ContainmentError::InvalidStat;
    let end = stat
        .windows(2)
        .rposition(|bytes| bytes == b") ")
        .ok_or_else(invalid)?;
    let (head, tail) = stat.split_at(end);
    let comm_offset = head
        .windows(2)
        .position(|bytes| bytes == b" (")
        .ok_or_else(invalid)?;
    let pid = std::str::from_utf8(&head[..comm_offset]).map_err(|_| invalid())?;
    if pid.parse::<i32>().map_err(|_| invalid())? != expected.as_raw() {
        return Err(invalid());
    }
    let mut fields = tail[2..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let state = fields.next().ok_or_else(invalid)?;
    if state.len() != 1 || !state[0].is_ascii_alphabetic() {
        return Err(invalid());
    }
    let parent = std::str::from_utf8(fields.next().ok_or_else(invalid)?)
        .map_err(|_| invalid())?
        .parse::<i32>()
        .map_err(|_| invalid())?;
    if parent < 0 {
        return Err(invalid());
    }
    Ok(Pid::from_raw(parent))
}
