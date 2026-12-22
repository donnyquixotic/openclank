//! How OpenClank runs `git` itself, for `/diff`: with fixed arguments, and
//! running no program the repository's files or a sandboxed command can
//! set up: no hook, no filesystem monitor, no submodule recursion and no
//! bare repository Git finds by itself. Your
//! own Git configuration applies, as to your checkout (C12).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use super::plain;

/// Runs `git` in `dir` with `args`: its standard output, or its error as
/// the failure.
pub(super) fn git<I, S>(dir: &Path, args: I) -> io::Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = run(dir, args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other(format!(
            "git: {}",
            text(&output.stderr).trim()
        )))
    }
}

/// Runs `git -C dir` with `args`, however it ends, as [`restricted`] does.
pub(super) fn run<I, S>(dir: &Path, args: I) -> io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let (mut command, _hooks) = restricted(dir)?;
    command.args(args).output()
}

/// How many names are tried for an empty hooks folder.
const NAMES_TRIED: usize = 100;

/// An empty folder of its own that `core.hooksPath` names, removed when
/// dropped.
pub(super) struct NoHooks(PathBuf);

impl NoHooks {
    /// Makes the folder in `temp` under this process's id and the next
    /// number of `counter`. A name already there is passed over, since what it
    /// holds may be a hook: an ended process may have left it, its id used
    /// again since.
    fn create(temp: &Path, counter: &AtomicU64) -> io::Result<Self> {
        let mut tries = 0;
        loop {
            let number = counter.fetch_add(1, Ordering::Relaxed);
            let folder = temp.join(format!("openclank-no-hooks-{}-{number}", process::id()));
            tries += 1;
            match fs::create_dir(&folder) {
                Ok(()) => return Ok(Self(folder)),
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists && tries < NAMES_TRIED => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for NoHooks {
    fn drop(&mut self) {
        // An empty folder in the temp directory: nothing is lost if it stays.
        let _ = fs::remove_dir(&self.0);
    }
}

/// `git -C dir` with no hook, no filesystem monitor, no submodule
/// recursion and no bare repository it finds by itself, ready for its
/// arguments, and the folder its hooks path names, which must outlive it.
pub(super) fn restricted(dir: &Path) -> io::Result<(Command, NoHooks)> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let hooks = NoHooks::create(&std::env::temp_dir(), &MADE)?;
    let mut hooks_path = std::ffi::OsString::from("core.hooksPath=");
    hooks_path.push(&hooks.0);
    let mut command = Command::new("git");
    // A test's `git` reads none of the developer's configuration, as its
    // fixtures don't; yours reads yours.
    #[cfg(any(test, feature = "test-support"))]
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
        .arg("-C")
        .arg(plain(dir))
        .arg("-c")
        .arg(hooks_path)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            // A bare repository is only files a sandboxed command could
            // write in the workspace.
            "-c",
            "safe.bareRepository=explicit",
        ]);
    Ok((command, hooks))
}

pub(super) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The names of `-z` output, as Git gives them.
pub(super) fn names(output: &[u8]) -> BTreeSet<Vec<u8>> {
    output
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests;
