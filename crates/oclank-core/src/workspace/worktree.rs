//! A writer's own checkout: a Git worktree of the repository under
//! `.oclank/worktrees/<slug>`, on the branch `oclank/<slug>`, from the
//! commit the repository is at. OpenClank runs `git` itself here, with fixed
//! arguments and no program the repository configures: no hook, no
//! filesystem monitor, no content filter, and no external diff or text
//! conversion. It writes nothing through a link the repository holds.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

/// Where the worktrees live, under the repository's top.
const WORKTREES: &str = ".oclank/worktrees";

/// The file naming the ignored files a new worktree gets a copy of, as in
/// Claude Code.
const INCLUDE: &str = ".worktreeinclude";

/// A writer's worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// The top of the repository it was made from.
    pub repository: PathBuf,
    /// `.oclank/worktrees/<slug>` under the repository's top.
    pub path: PathBuf,
    /// `oclank/<slug>`.
    pub branch: String,
    /// The commit it started from.
    pub base: String,
}

impl Worktree {
    /// Makes the worktree `slug` of the repository whose top is
    /// `repository`, from its current commit, with a copy of the ignored
    /// files its `.worktreeinclude` names; `None` before a first commit.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't make it, or a file couldn't be copied.
    pub fn make(repository: &Path, slug: &str) -> io::Result<Option<Self>> {
        let head = run(
            repository,
            ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )?;
        // `--quiet` fails with nothing said only where `HEAD` has no commit.
        if head.status.code() == Some(1) && head.stderr.is_empty() {
            return Ok(None);
        }
        let base = succeeded(head)?;
        let worktrees = management(repository)?;
        // The folder ignores itself, so `git status` stays clean.
        let ignore = worktrees.join(".gitignore");
        if fs::symlink_metadata(&ignore).is_ok_and(|meta| !meta.is_file()) {
            return Err(linked(&ignore));
        }
        fs::write(&ignore, "*\n")?;
        let tree = Self {
            repository: repository.to_owned(),
            path: worktrees.join(slug),
            branch: format!("oclank/{slug}"),
            base: text(&base).trim().to_owned(),
        };
        git(
            repository,
            repository,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new(&tree.branch),
                tree.path.as_os_str(),
                OsStr::new(&tree.base),
            ],
        )?;
        if let Err(error) = tree.copy_included() {
            return Err(match tree.remove() {
                Ok(()) => error,
                Err(left) => io::Error::other(format!(
                    "{error}, and its checkout at {} couldn't be removed: {left}",
                    tree.path.display()
                )),
            });
        }
        Ok(Some(tree))
    }

    /// The worktree a writer was given, at `path` on `branch` from `base`.
    #[must_use]
    pub fn at(path: &Path, branch: &str, base: &str) -> Self {
        let repository = path
            .ancestors()
            .nth(3)
            .map_or_else(|| path.to_owned(), Path::to_owned);
        Self {
            repository,
            path: path.to_owned(),
            branch: branch.to_owned(),
            base: base.to_owned(),
        }
    }

    /// How many files the repository whose top is `repository` has
    /// changed or added since its last commit.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't say.
    pub fn uncommitted(repository: &Path) -> io::Result<usize> {
        let status = git(
            repository,
            repository,
            ["status", "--porcelain", "-z", "--untracked-files=normal"],
        )?;
        Ok(status
            .split(|&byte| byte == 0)
            .filter(|entry| !entry.is_empty())
            .count())
    }

    /// Copies in the files `.worktreeinclude` names that are also ignored,
    /// so a tracked file is never copied.
    fn copy_included(&self) -> io::Result<()> {
        let include = self.repository.join(INCLUDE);
        if !include.is_file() {
            return Ok(());
        }
        let named = paths(&git(
            &self.repository,
            &self.repository,
            [
                OsStr::new("ls-files"),
                OsStr::new("-z"),
                OsStr::new("--others"),
                OsStr::new("--ignored"),
                OsStr::new("--exclude-from"),
                include.as_os_str(),
            ],
        )?);
        let ignored = paths(&git(
            &self.repository,
            &self.repository,
            [
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
        )?);
        for file in named.intersection(&ignored) {
            let from = self.repository.join(file);
            // A link is never followed, here or in the checkout.
            if file.starts_with(WORKTREES)
                || !fs::symlink_metadata(&from).is_ok_and(|meta| meta.is_file())
            {
                continue;
            }
            let to = self.path.join(file);
            if let Some(link) = to
                .ancestors()
                .take_while(|ancestor| *ancestor != self.path)
                .find(|ancestor| fs::symlink_metadata(ancestor).is_ok_and(|meta| meta.is_symlink()))
            {
                return Err(linked(link));
            }
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(from, to)?;
        }
        Ok(())
    }

    /// The files that differ from the commit it started from, its commits
    /// and its uncommitted work alike, relative to its top.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't list them.
    pub fn changed(&self) -> io::Result<Vec<String>> {
        let mut changed = paths(&git(
            &self.repository,
            &self.path,
            [
                "diff",
                "-z",
                "--name-only",
                "--no-ext-diff",
                "--no-textconv",
                &self.base,
            ],
        )?);
        changed.extend(paths(&git(
            &self.repository,
            &self.path,
            ["ls-files", "-z", "--others", "--exclude-standard"],
        )?));
        Ok(changed.into_iter().collect())
    }

    /// Removes the worktree, its uncommitted work included, and its branch.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't remove them.
    pub fn remove(&self) -> io::Result<()> {
        git(
            &self.repository,
            &self.repository,
            [
                OsStr::new("worktree"),
                OsStr::new("remove"),
                OsStr::new("--force"),
                self.path.as_os_str(),
            ],
        )?;
        git(
            &self.repository,
            &self.repository,
            ["branch", "-D", &self.branch],
        )?;
        Ok(())
    }
}

/// `.oclank/worktrees` under `repository`, made if missing, where no
/// part is a link.
fn management(repository: &Path) -> io::Result<PathBuf> {
    let worktrees = repository.join(WORKTREES);
    fs::create_dir_all(&worktrees)?;
    for part in [repository.join(".oclank"), worktrees.clone()] {
        if fs::symlink_metadata(&part)?.is_symlink() {
            return Err(linked(&part));
        }
    }
    Ok(worktrees)
}

fn linked(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{} is a link, which isn't followed",
        path.display()
    ))
}

/// Runs `git` in `dir` with `args`, where `repository` configures no
/// program that runs: its standard output, or its error as the failure.
fn git<I, S>(repository: &Path, dir: &Path, args: I) -> io::Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let filters = filters(repository)?;
    let mut command = plain(dir)?;
    for name in &filters {
        for key in ["clean", "smudge", "process"] {
            command.0.arg("-c").arg(format!("filter.{name}.{key}="));
        }
        command
            .0
            .arg("-c")
            .arg(format!("filter.{name}.required=false"));
    }
    succeeded(command.0.args(args).output()?)
}

/// As [`git`], for what runs no filter.
fn run<I, S>(dir: &Path, args: I) -> io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    plain(dir)?.0.args(args).output()
}

/// The content filters the repository's configuration names.
fn filters(repository: &Path) -> io::Result<BTreeSet<String>> {
    let listed = run(repository, ["config", "--get-regexp", r"^filter\."])?;
    // Nothing listed is no filter.
    Ok(text(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let key = line.split_whitespace().next()?;
            let name = key.strip_prefix("filter.")?;
            Some(name.rsplit_once('.')?.0.to_owned())
        })
        .collect())
}

/// `git -C dir` with no hook and no filesystem monitor: `core.hooksPath`
/// names an empty folder of its own outside the repository, removed with
/// the command.
fn plain(dir: &Path) -> io::Result<Hookless> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let hooks = std::env::temp_dir().join(format!(
        "oclank-no-hooks-{}-{}",
        process::id(),
        MADE.fetch_add(1, Ordering::Relaxed)
    ));
    // Made here, so nothing else put a hook in it.
    fs::create_dir(&hooks)?;
    let mut hooks_path = std::ffi::OsString::from("core.hooksPath=");
    hooks_path.push(&hooks);
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .arg("-c")
        .arg(hooks_path)
        .args(["-c", "core.fsmonitor=false"]);
    Ok(Hookless(command, hooks))
}

/// A `git` command and the empty hooks folder it names, removed after.
struct Hookless(Command, PathBuf);

impl Drop for Hookless {
    fn drop(&mut self) {
        // An empty folder in the temp directory: nothing is lost if it stays.
        let _ = fs::remove_dir(&self.1);
    }
}

/// `output`'s standard output, or its error as the failure.
fn succeeded(output: Output) -> io::Result<Vec<u8>> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other(format!(
            "git: {}",
            text(&output.stderr).trim()
        )))
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The paths of `-z` output.
fn paths(output: &[u8]) -> BTreeSet<String> {
    output
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(text)
        .collect()
}

#[cfg(test)]
mod tests;
