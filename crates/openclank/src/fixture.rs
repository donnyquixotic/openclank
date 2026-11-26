//! Fixtures the binary's unit tests share: a key no output may show, a
//! temporary directory that removes itself, and whether a process runs.

use std::env;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use openclank_core::record::SessionId;

/// A key the tests configure.
pub(crate) const KEY: &str = "fixture-key-0123456789";

/// A directory under the system's temporary directory, unique to one test and
/// removed with everything in it when dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// Names a fresh directory for `label`'s tests, without creating it.
    pub(crate) fn named(label: &str) -> Self {
        Self(env::temp_dir().join(format!("openclank-{label}-{}", SessionId::generate())))
    }

    /// Creates a fresh directory for `label`'s tests.
    pub(crate) fn created(label: &str) -> Self {
        Self::created_in(&env::temp_dir(), label)
    }

    /// Creates an owned temporary directory on the fixture filesystem `parent` selects.
    pub(crate) fn created_in(parent: &Path, label: &str) -> Self {
        let scratch = Self(parent.join(format!("openclank-{label}-{}", SessionId::generate())));
        fs::create_dir_all(&scratch).unwrap();
        scratch
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Some tests never create the directory, and a failed removal only
        // leaves litter in the temporary directory, so neither fails the test.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether the process `pid` still runs, waiting up to `for_up_to` for it
/// to end.
pub(crate) fn ends_within(pid: u32, for_up_to: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + for_up_to;
    loop {
        if !running(pid) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Whether the process `pid` still runs.
#[cfg(unix)]
pub(crate) fn running(pid: u32) -> bool {
    rustix::process::Pid::from_raw(i32::try_from(pid).unwrap())
        .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
}

/// Whether the process `pid` still runs, as `tasklist` lists it.
#[cfg(windows)]
pub(crate) fn running(pid: u32) -> bool {
    let listed = std::process::Command::new("tasklist")
        .args(["/NH", "/FI", &format!("PID eq {pid}")])
        .output()
        .unwrap();
    let pid = pid.to_string();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(pid.as_str()))
}
