//! A writer's own checkout: a Git worktree of the repository under
//! `.oclank/worktrees/<slug>`, on the branch `oclank/<slug>`, from the
//! commit the repository is at. OpenClank runs `git` itself here, with fixed
//! arguments and nothing the repository configures: no hooks, no
//! filesystem monitor, and no external diff or text conversion.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        let Ok(base) = git(
            repository,
            repository,
            ["rev-parse", "--verify", "HEAD^{commit}"],
        ) else {
            return Ok(None);
        };
        let worktrees = repository.join(WORKTREES);
        fs::create_dir_all(hooks(repository))?;
        // The folder ignores itself, so `git status` stays clean.
        fs::write(worktrees.join(".gitignore"), "*\n")?;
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
        tree.copy_included()?;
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
            if file.starts_with(WORKTREES) {
                continue;
            }
            let to = self.path.join(file);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(self.repository.join(file), to)?;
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

/// The empty folder `core.hooksPath` names, so no hook runs.
fn hooks(repository: &Path) -> PathBuf {
    repository.join(WORKTREES).join(".hooks")
}

/// Runs `git` in `dir` with `args`, where nothing `repository` configures
/// runs: its standard output, or its error as the failure.
fn git<I, S>(repository: &Path, dir: &Path, args: I) -> io::Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut hooks_path = std::ffi::OsString::from("core.hooksPath=");
    hooks_path.push(hooks(repository));
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("-c")
        .arg(hooks_path)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .output()?;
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
