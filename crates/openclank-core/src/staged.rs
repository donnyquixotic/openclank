//! Replacing a file whole: the new bytes go to a file of their own beside it,
//! named for this process and the attempt, which is then renamed over it, so
//! a reader finds the old file or the new one and two writers, in one
//! process or two, never share a staged file.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `target` with `bytes`, making its folder first if it's missing.
/// The file keeps `permissions`, or else the ones `target` has, or else the
/// defaults a new file gets.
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

/// Creates `path`, which must not exist, holding `bytes` with `permissions`.
fn write_new(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    match permissions {
        Some(permissions) => file.set_permissions(permissions),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;

    use super::replace;
    use crate::scratch::Scratch;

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
