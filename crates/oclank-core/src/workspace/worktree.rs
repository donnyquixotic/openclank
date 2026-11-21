//! A writer's own checkout: a Git worktree of the repository under
//! `.oclank/worktrees/<slug>`, on the branch `oclank/<slug>`, from the
//! commit the repository is at. OpenClank runs `git` itself here, with fixed
//! arguments, and never asks it for a file's content in the working tree:
//! the worktree is made without a checkout, its files are written from the
//! commit's objects, and changes are found by hashing files without
//! filters. So no hook, filter, filesystem monitor, external diff or text
//! conversion the repository configures runs. It writes nothing through a
//! link the repository holds.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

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

/// One file of a commit's tree.
struct Entry {
    mode: String,
    oid: String,
}

impl Worktree {
    /// Makes the worktree `slug` of the repository whose top is
    /// `repository`, from its current commit, with a copy of the ignored
    /// files its `.worktreeinclude` names; `None` where `HEAD` names a
    /// branch with no commit yet.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't make it, or a file couldn't be written.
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
        git(
            repository,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--no-checkout"),
                OsStr::new("-b"),
                OsStr::new(&tree.branch),
                tree.path.as_os_str(),
                OsStr::new(&tree.base),
            ],
        )?;
        if let Err(error) = tree.fill() {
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

    /// Writes the commit's files into the worktree and its index, then
    /// copies in the ignored files `.worktreeinclude` names.
    fn fill(&self) -> io::Result<()> {
        let entries = tree(&self.path, &self.base)?;
        let blobs: Vec<(&String, &Entry)> = entries
            .iter()
            .filter(|(_, entry)| entry.mode != "160000")
            .collect();
        let contents = objects(&self.path, blobs.iter().map(|(_, entry)| &*entry.oid))?;
        for ((path, entry), content) in blobs.into_iter().zip(contents) {
            write_entry(&self.path.join(path), &entry.mode, &content)?;
        }
        git(&self.path, ["read-tree", &self.base])?;
        self.copy_included()
    }

    /// Copies in the files `.worktreeinclude` names that are also ignored,
    /// so a tracked file is never copied.
    fn copy_included(&self) -> io::Result<()> {
        let include = self.repository.join(INCLUDE);
        if !fs::symlink_metadata(&include).is_ok_and(|meta| meta.is_file()) {
            return Ok(());
        }
        let named = paths(&git(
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
    /// Returns why `git` couldn't list or hash them.
    pub fn changed(&self) -> io::Result<Vec<String>> {
        differences(&self.path, &self.base)
    }

    /// Removes the worktree, its uncommitted work included, and its branch.
    ///
    /// # Errors
    ///
    /// Returns why the folder or `git` couldn't remove them.
    pub fn remove(&self) -> io::Result<()> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_symlink() => return Err(linked(&self.path)),
            Ok(_) => fs::remove_dir_all(&self.path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        git(&self.repository, ["worktree", "prune"])?;
        git(&self.repository, ["branch", "-D", &self.branch])?;
        Ok(())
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

/// The files of the commit `base`, by path.
fn tree(dir: &Path, base: &str) -> io::Result<BTreeMap<String, Entry>> {
    let listed = git(dir, ["ls-tree", "-r", "-z", "--full-tree", base])?;
    let entries = listed
        .split(|&byte| byte == 0)
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let line = text(line);
            let (meta, path) = line.split_once('\t')?;
            let mut meta = meta.split(' ');
            let mode = meta.next()?.to_owned();
            let oid = meta.nth(1)?.to_owned();
            Some((path.to_owned(), Entry { mode, oid }))
        })
        .collect();
    Ok(entries)
}

/// The content of each object `oids` names, in order, from
/// `git cat-file --batch`, which applies no filter.
fn objects<'a>(dir: &Path, oids: impl Iterator<Item = &'a str>) -> io::Result<Vec<Vec<u8>>> {
    let asked: Vec<String> = oids.map(|oid| format!("{oid}\n")).collect();
    let mut hookless = plain(dir)?;
    let mut child = hookless
        .0
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("git cat-file has no input"))?;
    let count = asked.len();
    // Written beside the reading, so neither pipe fills and waits.
    let writing = thread::spawn(move || {
        asked
            .iter()
            .try_for_each(|line| input.write_all(line.as_bytes()))
    });
    let mut output = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("git cat-file has no output"))?,
    );
    let mut contents = Vec::with_capacity(count);
    for _ in 0..count {
        let mut header = String::new();
        output.read_line(&mut header)?;
        let size: usize = header
            .split(' ')
            .nth(2)
            .and_then(|size| size.trim().parse().ok())
            .ok_or_else(|| io::Error::other(format!("git cat-file: {}", header.trim())))?;
        let mut content = vec![0; size];
        output.read_exact(&mut content)?;
        // Each object is followed by a newline.
        output.read_exact(&mut [0])?;
        contents.push(content);
    }
    writing
        .join()
        .map_err(|_| io::Error::other("git cat-file's input stopped"))??;
    child.wait()?;
    Ok(contents)
}

/// Writes `content` at `path` as a file of `mode`: a link for `120000`,
/// executable for `100755`.
fn write_entry(path: &Path, mode: &str, content: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    if mode == "120000" {
        use std::os::unix::ffi::OsStrExt;
        return std::os::unix::fs::symlink(OsStr::from_bytes(content), path);
    }
    fs::write(path, content)?;
    #[cfg(unix)]
    if mode == "100755" {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The files of the working tree at `dir` that differ from the commit
/// `base`, hashed without filters: changed, added or removed.
fn differences(dir: &Path, base: &str) -> io::Result<Vec<String>> {
    let committed = tree(dir, base)?;
    let mut present = paths(&git(dir, ["ls-files", "-z"])?);
    present.extend(paths(&git(
        dir,
        ["ls-files", "-z", "--others", "--exclude-standard"],
    )?));
    let mut changed = BTreeSet::new();
    let mut hashing = Vec::new();
    for path in committed.keys().chain(&present) {
        let at = dir.join(path);
        match (committed.get(path), fs::symlink_metadata(&at)) {
            (Some(entry), _) if entry.mode == "160000" => {}
            (Some(_), Err(_)) | (None, Ok(_)) => {
                changed.insert(path.clone());
            }
            (None, Err(_)) => {}
            (Some(entry), Ok(meta)) => {
                if meta.is_symlink() == (entry.mode == "120000") {
                    hashing.push((path.clone(), at, meta.is_symlink()));
                } else {
                    changed.insert(path.clone());
                }
            }
        }
    }
    let hashes = hash(dir, &hashing)?;
    for ((path, ..), oid) in hashing.iter().zip(hashes) {
        if committed.get(path).is_some_and(|entry| entry.oid != oid) {
            changed.insert(path.clone());
        }
    }
    Ok(changed.into_iter().collect())
}

/// The object id of each file of `files`, hashed with no filter: files in
/// one `git hash-object`, and a link by its target, as Git stores one.
fn hash(dir: &Path, files: &[(String, PathBuf, bool)]) -> io::Result<Vec<String>> {
    let named: Vec<&Path> = files
        .iter()
        .filter(|(.., link)| !link)
        .map(|(_, at, _)| at.as_path())
        .collect();
    let mut hashed = hashing(dir, &["--stdin-paths"], paths_in(&named)?)?.into_iter();
    files
        .iter()
        .map(|(_, at, link)| {
            if *link {
                let target = fs::read_link(at)?.into_os_string().into_encoded_bytes();
                hashing(dir, &["--stdin"], target)?
                    .pop()
                    .ok_or_else(|| io::Error::other("git hash-object said nothing"))
            } else {
                hashed
                    .next()
                    .ok_or_else(|| io::Error::other("git hash-object said too little"))
            }
        })
        .collect()
}

/// `paths`, one a line, for `--stdin-paths`; a path with a newline can't
/// be named so.
fn paths_in(paths: &[&Path]) -> io::Result<Vec<u8>> {
    let mut lines = Vec::new();
    for path in paths {
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.contains(&b'\n') {
            return Err(io::Error::other(format!(
                "{} has a newline in its name",
                path.display()
            )));
        }
        lines.extend_from_slice(bytes);
        lines.push(b'\n');
    }
    Ok(lines)
}

/// The ids `git hash-object --no-filters` with `args` gives `input`, one
/// a line.
fn hashing(dir: &Path, args: &[&str], input: Vec<u8>) -> io::Result<Vec<String>> {
    let mut hookless = plain(dir)?;
    let mut child = hookless
        .0
        .args(["hash-object", "--no-filters"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut writer = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("git hash-object has no input"))?;
    // Written beside the reading, so neither pipe fills and waits.
    let writing = thread::spawn(move || writer.write_all(&input));
    let output = child.wait_with_output()?;
    writing
        .join()
        .map_err(|_| io::Error::other("git hash-object's input stopped"))??;
    Ok(text(&succeeded(output)?)
        .lines()
        .map(str::to_owned)
        .collect())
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
    succeeded(run(dir, args)?)
}

/// Runs `git` in `dir` with `args`, however it ends.
fn run<I, S>(dir: &Path, args: I) -> io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    plain(dir)?.0.args(args).output()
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
