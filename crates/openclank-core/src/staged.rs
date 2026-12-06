//! Replacing a file whole: the new bytes go to a file of their own beside it,
//! named for this process and the attempt, synced and then renamed over it,
//! so a reader finds the old file or the new one, even after a power cut,
//! and two writers, in one process or two, never share a staged file. A link
//! at the target is replaced, not followed: the workspace's tools write to
//! paths whose links were resolved when they were checked.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `target` with `bytes`, making its folder first if it's missing.
/// The file has `permissions`, or else the ones `target` has, or else the
/// defaults a new file gets, before any byte is written to it.
///
/// # Errors
///
/// Returns the failure to read `target`'s permissions, other than its
/// absence, or to make, write or rename the staged file, which is then
/// removed.
pub fn replace(
    target: &Path,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    fs::create_dir_all(dir)?;
    let permissions = match (permissions, fs::metadata(target)) {
        (Some(permissions), _) => Some(permissions),
        (None, Ok(metadata)) => Some(metadata.permissions()),
        (None, Err(error)) if error.kind() == io::ErrorKind::NotFound => None,
        (None, Err(error)) => return Err(error),
    };
    let attempt = ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    let staged = dir.join(format!(
        ".{}.openclank-{}-{attempt}",
        name.to_string_lossy(),
        process::id()
    ));
    let written = write_new(&staged, bytes, permissions).and_then(|()| fs::rename(&staged, target));
    if written.is_err() {
        // A leftover staged file is harmless but untidy; its removal
        // failing too changes nothing the caller can act on.
        fs::remove_file(&staged).ok();
    }
    written
}

/// Creates `path`, which must not exist, with `permissions`, then writes
/// and syncs `bytes`.
fn write_new(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;

    use super::replace;
    use crate::scratch::Scratch;

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_mode_and_a_link_is_replaced_not_followed() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let scratch = Scratch::new();
        let private = scratch.join("private.toml");
        fs::write(&private, "old").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
        replace(&private, b"new", None).unwrap();
        let mode = fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // A link the workspace checked could be swapped after; writing
        // through it would reach wherever it now points.
        let outside = scratch.join("outside.txt");
        fs::write(&outside, "kept").unwrap();
        let link = scratch.join("link.txt");
        symlink(&outside, &link).unwrap();
        replace(&link, b"new", None).unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "kept");
        assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
    }

    #[test]
    fn two_saves_at_once_both_land_whole() {
        let scratch = Scratch::new();
        let target = scratch.join("rules.toml");
        let versions = [vec![b'a'; 256 * 1024], vec![b'b'; 256 * 1024]];
        thread::scope(|scope| {
            for version in &versions {
                let target = &target;
                scope.spawn(move || {
                    for _ in 0..50 {
                        replace(target, version, None).unwrap();
                    }
                });
            }
        });
        let saved = fs::read(&target).unwrap();
        assert!(versions.contains(&saved), "a save landed torn");
        let left: Vec<_> = fs::read_dir(&*scratch)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["rules.toml"]);
    }
}
