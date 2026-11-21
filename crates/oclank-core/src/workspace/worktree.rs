//! A writer's own checkout: a Git worktree of the repository under
//! `.oclank/worktrees/<slug>`, on the branch `oclank/<slug>`, from the
//! commit the repository is at. OpenClank runs `git` itself here, with fixed
//! arguments, and runs no program the repository's files or a sandboxed
//! command can set up: no hook, no filesystem monitor, no submodule
//! recursion, and listing with no external diff or text conversion. Your
//! own Git configuration applies, as to your checkout (C12). It writes
//! nothing through a link the repository holds, and file names stay bytes.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output, Stdio};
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
    /// files its `.worktreeinclude` names; `None` where `HEAD` names a
    /// branch with no commit yet.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't make it, or a file couldn't be copied.
    pub fn make(repository: &Path, slug: &str) -> io::Result<Option<Self>> {
        let Some(base) = head(repository)? else {
            return Ok(None);
        };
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
            base,
        };
        // An earlier writer's checkout or branch is never reused, so what a
        // failure below removes is only what this one made.
        if fs::symlink_metadata(&tree.path).is_ok() {
            return Err(io::Error::other(format!(
                "{} already exists",
                tree.path.display()
            )));
        }
        if tree.branch_exists()? {
            return Err(io::Error::other(format!(
                "the branch {} already exists",
                tree.branch
            )));
        }
        let made = git(
            repository,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new(&tree.branch),
                plain(&tree.path).as_os_str(),
                OsStr::new(&tree.base),
            ],
        )
        .and_then(|_| tree.copy_included());
        if let Err(error) = made {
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
    /// changed, added or removed since its last commit.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't say.
    pub fn uncommitted(repository: &Path) -> io::Result<usize> {
        let Some(base) = head(repository)? else {
            return Ok(0);
        };
        Ok(differences(repository, &base)?.len())
    }

    /// Copies in the files `.worktreeinclude` names that are also ignored,
    /// so a tracked file is never copied, and never through a link.
    fn copy_included(&self) -> io::Result<()> {
        let include = self.repository.join(INCLUDE);
        if !fs::symlink_metadata(&include).is_ok_and(|meta| meta.is_file()) {
            return Ok(());
        }
        let include = plain(&include);
        let named = names(&git(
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
        let ignored = names(&git(
            &self.repository,
            [
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
        )?);
        // A name that isn't text can't be joined to a path everywhere, so
        // it isn't copied.
        for file in named
            .intersection(&ignored)
            .filter_map(|name| std::str::from_utf8(name).ok())
        {
            let from = self.repository.join(file);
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
    /// and its uncommitted work alike, relative to its top, as text.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't list them.
    pub fn changed(&self) -> io::Result<Vec<String>> {
        differences(&self.path, &self.base)
    }

    /// What applying its work takes: every change staged in it, then the
    /// binary patch from the commit it started from, and the files that
    /// patch touches. Git stages regular files and links only, and skips
    /// any other kind of file; a change that isn't to a regular file, such
    /// as a link or a submodule, isn't applied.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't stage or list a change, a change that
    /// isn't to a regular file, or a name that isn't text.
    pub fn patch(&self) -> io::Result<(Vec<u8>, Vec<String>)> {
        git(&self.path, ["add", "-A"])?;
        let listed = git(
            &self.path,
            [
                "diff",
                "--cached",
                "--raw",
                "-z",
                "--no-renames",
                "--no-relative",
                "--ignore-submodules=all",
                &self.base,
            ],
        )?;
        let files = regular_changes(&listed)?;
        // Fixed prefixes and no color, so `git apply` reads the paths listed,
        // whatever your configuration prints.
        let patch = git(
            &self.path,
            [
                "diff",
                "--cached",
                "--binary",
                "--full-index",
                "--no-color",
                "--no-relative",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                &self.base,
            ],
        )?;
        Ok((patch, files))
    }

    /// Of `files`, those that in the repository's own folder no longer
    /// match the commit the worktree started from, or are there where the
    /// commit has none, so an apply would overwrite them.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't compare them.
    pub fn conflicts(&self, files: &[String]) -> io::Result<Vec<String>> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let named: Vec<String> = files
            .iter()
            .map(|file| format!(":(literal){file}"))
            .collect();
        let mut changed = names(&git(
            &self.repository,
            [
                "diff",
                "--name-only",
                "-z",
                "--no-color",
                "--no-relative",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                &self.base,
                "--",
            ]
            .into_iter()
            .chain(named.iter().map(String::as_str)),
        )?);
        changed.extend(names(&git(
            &self.repository,
            ["ls-files", "-z", "--others", "--"]
                .into_iter()
                .chain(named.iter().map(String::as_str)),
        )?));
        Ok(changed.iter().map(|name| text(name)).collect())
    }

    /// Applies `patch` to the repository's own folder as uncommitted
    /// changes: `git apply` checks every file before it writes any, and
    /// refuses a path outside the repository or through a link.
    ///
    /// # Errors
    ///
    /// Returns why `git` didn't apply it.
    pub fn apply(&self, patch: &[u8]) -> io::Result<()> {
        let output = run_with(
            &self.repository,
            ["apply", "--binary", "--whitespace=nowarn", "-"],
            Some(patch),
        )?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "git: {}",
                text(&output.stderr).trim()
            )))
        }
    }

    /// Puts `files`, named from the repository's top, back in the
    /// repository's own folder as the commit the worktree started from has
    /// them, content and mode alike.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't restore them.
    pub fn restore(&self, files: &[String]) -> io::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let named: Vec<String> = files
            .iter()
            .map(|file| format!(":(literal){file}"))
            .collect();
        let source = format!("--source={}", self.base);
        git(
            &self.repository,
            ["restore", source.as_str(), "--worktree", "--"]
                .into_iter()
                .chain(named.iter().map(String::as_str)),
        )?;
        Ok(())
    }

    /// Removes the worktree, its uncommitted work included, and its branch.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't remove them.
    pub fn remove(&self) -> io::Result<()> {
        if fs::symlink_metadata(&self.path).is_ok() {
            git(
                &self.repository,
                [
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
                    OsStr::new("--force"),
                    plain(&self.path).as_os_str(),
                ],
            )?;
        }
        if self.branch_exists()? {
            git(&self.repository, ["branch", "-D", &self.branch])?;
        }
        Ok(())
    }

    fn branch_exists(&self) -> io::Result<bool> {
        let branch = format!("refs/heads/{}", self.branch);
        let shown = run(
            &self.repository,
            ["show-ref", "--verify", "--quiet", &branch],
        )?;
        Ok(shown.status.success())
    }
}

/// The commit `HEAD` names in `repository`; `None` only where it names a
/// branch that doesn't exist yet.
fn head(repository: &Path) -> io::Result<Option<String>> {
    let symbolic = run(repository, ["symbolic-ref", "-q", "HEAD"])?;
    if symbolic.status.success() {
        let branch = text(&symbolic.stdout).trim().to_owned();
        let exists = run(repository, ["show-ref", "--verify", "--quiet", &branch])?;
        // `show-ref --verify` fails with 1 for a ref that isn't there.
        if exists.status.code() == Some(1) {
            return Ok(None);
        }
    }
    let commit = git(repository, ["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok(Some(text(&commit).trim().to_owned()))
}

/// The files of the working tree at `dir` that differ from the commit
/// `base`, as Git lists them, and the untracked ones it doesn't ignore.
fn differences(dir: &Path, base: &str) -> io::Result<Vec<String>> {
    let listed = git(
        dir,
        [
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            base,
        ],
    )?;
    // Each change is its status, then its name.
    let mut changed: BTreeSet<Vec<u8>> = listed
        .split(|&byte| byte == 0)
        .skip(1)
        .step_by(2)
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    changed.extend(names(&git(
        dir,
        ["ls-files", "-z", "--others", "--exclude-standard"],
    )?));
    Ok(changed.iter().map(|name| text(name)).collect())
}

/// `.oclank/worktrees` under `repository`, each part checked not to be a
/// link before the next is made in it.
fn management(repository: &Path) -> io::Result<PathBuf> {
    let mut at = repository.to_owned();
    for part in [".oclank", "worktrees"] {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_symlink() || !meta.is_dir() => return Err(linked(&at)),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&at)?,
            Err(error) => return Err(error),
        }
    }
    Ok(at)
}

fn linked(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{} is a link or not a folder, which isn't followed",
        path.display()
    ))
}

/// Runs `git` in `dir` with `args`: its standard output, or its error as
/// the failure.
fn git<I, S>(dir: &Path, args: I) -> io::Result<Vec<u8>>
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

/// Runs `git -C dir` with `args`, however it ends, with no hook, no
/// filesystem monitor and no submodule recursion: `core.hooksPath` names
/// an empty folder of its own outside the repository, removed after.
fn run<I, S>(dir: &Path, args: I) -> io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with(dir, args, None)
}

/// As [`run`], with `input` on `git`'s standard input.
fn run_with<I, S>(dir: &Path, args: I, input: Option<&[u8]>) -> io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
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
        .arg(plain(dir))
        .arg("-c")
        .arg(hooks_path)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
        ])
        .args(args);
    let output = match input {
        None => command.output(),
        Some(input) => fed(&mut command, input),
    };
    // An empty folder in the temp directory: nothing is lost if it stays.
    let _ = fs::remove_dir(&hooks);
    output
}

/// Runs `command` with `input` on its standard input, written beside the
/// reading so neither pipe fills and waits.
fn fed(command: &mut Command, input: &[u8]) -> io::Result<Output> {
    use std::io::Write as _;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("git has no input"))?;
    let input = input.to_vec();
    let writing = std::thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output()?;
    writing
        .join()
        .map_err(|_| io::Error::other("git's input stopped"))??;
    Ok(output)
}

/// `path` without the `\\?\` prefix a resolved path has on Windows,
/// which `git` doesn't take; any other path as it is.
fn plain(path: &Path) -> PathBuf {
    let shown = path.as_os_str().to_string_lossy();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        Some(rest) => rest.strip_prefix(r"UNC\").map_or_else(
            || path.to_owned(),
            |share| PathBuf::from(format!(r"\\{share}")),
        ),
        None => path.to_owned(),
    }
}

/// The paths of `git diff --raw -z` output, each of whose old and new
/// modes is a regular file's, or none.
fn regular_changes(listed: &[u8]) -> io::Result<Vec<String>> {
    let mut fields = listed
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty());
    let mut files = Vec::new();
    while let (Some(meta), Some(name)) = (fields.next(), fields.next()) {
        let name = String::from_utf8(name.to_vec())
            .map_err(|_| io::Error::other("a file's name in its checkout isn't text"))?;
        // `:<old mode> <new mode> <old id> <new id> <status>`
        let meta = text(meta);
        let mut modes = meta.trim_start_matches(':').split(' ').take(2);
        if !modes.all(|mode| matches!(mode, "100644" | "100755" | "000000")) {
            return Err(io::Error::other(format!(
                "{name} is a link or a submodule, which isn't applied"
            )));
        }
        files.push(name);
    }
    Ok(files)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The names of `-z` output, as Git gives them.
fn names(output: &[u8]) -> BTreeSet<Vec<u8>> {
    output
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests;
