//! What changed in a Git working tree since a commit, file by file, and
//! one file's change: what `/diff` shows of your folder. OpenClank runs
//! `git` itself, as for a writer's worktree, with no hook, filesystem
//! monitor, external diff or text conversion, and it writes nothing, not
//! even Git's index. A file's change is read up to [`MAX_SHOWN`].

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::Duration;

use super::worktree::{git, names, restricted, text};
use crate::tools::Stop;

/// The most of one file's change that is read.
pub const MAX_SHOWN: usize = 8 << 20;

/// How far into a file Git looks for a zero byte to call it binary.
const BINARY_WITHIN: usize = 8000;

/// A working tree compared with a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compared {
    top: PathBuf,
    base: String,
}

/// A changed file, its name from the working tree's top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub status: Status,
    pub content: Content,
}

/// Whether a file is new, deleted or changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Changed,
    New,
    Deleted,
}

/// What kind of change a file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// Lines added and removed.
    Text {
        added: u64,
        removed: u64,
    },
    Binary,
    /// A new file over [`MAX_SHOWN`], in bytes, whose lines aren't counted.
    Large(u64),
    Link,
    /// Opened, Git's diff gives the commits it was and is at.
    Submodule,
    /// A repository inside yours, which Git doesn't look into.
    Repository,
}

/// One file's change, as it can be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The diff, or a new file's lines each marked added, up to
    /// [`MAX_SHOWN`]; `cut` when there was more.
    Diff { text: String, cut: bool },
    /// Its size, when the file is there.
    Binary(Option<u64>),
    /// Where the link points; it's never followed.
    Link(String),
    /// Gone since it was listed.
    Gone,
    /// Nothing more than its listing says: a repository.
    Listed,
}

impl Compared {
    /// The working tree whose top is `top` against its last commit, or
    /// against nothing before the first one.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't say.
    pub fn last_commit(top: &Path) -> io::Result<Self> {
        let head = git(top, ["rev-parse", "-q", "--verify", "HEAD^{commit}"]);
        let base = match head {
            Ok(head) => head,
            Err(_) => git(top, ["hash-object", "-t", "tree", "--stdin"])?,
        };
        Ok(Self {
            top: top.to_owned(),
            base: text(&base).trim().to_owned(),
        })
    }

    /// The files changed since the commit, new ones Git doesn't ignore
    /// included, by name. A submodule shows only when its commit changed:
    /// looking inside it would run the filters its own configuration sets.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't list them, or that `stop` fired.
    pub fn changes(&self, stop: &Stop) -> io::Result<Vec<Change>> {
        let raw = self.diff(&["--raw", "-z"], None, stop)?;
        let counts = self.diff(&["--numstat", "-z"], None, stop)?;
        let untracked = self.read(&["ls-files", "-z", "--others", "--exclude-standard"], stop)?;
        let mut changes = tracked(&raw.0, &counts.0);
        for name in names(&untracked.0) {
            stop.check().map_err(io::Error::other)?;
            let path = text(&name);
            let content = if path.ends_with('/') {
                Content::Repository
            } else {
                self.untracked(&path)?
            };
            changes.push(Change {
                path: path.trim_end_matches('/').to_owned(),
                status: Status::New,
                content,
            });
        }
        changes.sort_by(|one, other| one.path.cmp(&other.path));
        Ok(changes)
    }

    /// What `change` holds now.
    ///
    /// # Errors
    ///
    /// Returns why `git` or the file couldn't be read, or that `stop`
    /// fired.
    pub fn shown(&self, change: &Change, stop: &Stop) -> io::Result<Shown> {
        let path = self.top.join(&change.path);
        let missing = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => Ok(Shown::Gone),
            _ => Err(error),
        };
        match change.content {
            Content::Repository => Ok(Shown::Listed),
            Content::Binary => Ok(Shown::Binary(
                fs::metadata(path).ok().map(|meta| meta.len()),
            )),
            Content::Link => fs::read_link(path)
                .map(|target| Shown::Link(target.display().to_string()))
                .or_else(missing),
            Content::Text { .. } | Content::Large(_) | Content::Submodule => {
                let (diff, cut) = self.diff(&["-p"], Some(&change.path), stop)?;
                // Git compares only what it tracks; a new file it doesn't is
                // read whole.
                if diff.is_empty() && change.status == Status::New {
                    return added_lines(&path).or_else(missing);
                }
                Ok(Shown::Diff {
                    text: text(&diff),
                    cut,
                })
            }
        }
    }

    /// What a new file Git doesn't track holds, counted by reading it.
    fn untracked(&self, path: &str) -> io::Result<Content> {
        let full = self.top.join(path);
        let meta = fs::symlink_metadata(&full)?;
        if meta.is_symlink() {
            return Ok(Content::Link);
        }
        if meta.len() > MAX_SHOWN as u64 {
            return Ok(Content::Large(meta.len()));
        }
        let bytes = fs::read(&full)?;
        if bytes.iter().take(BINARY_WITHIN).any(|&byte| byte == 0) {
            return Ok(Content::Binary);
        }
        Ok(Content::Text {
            added: line_count(&bytes),
            removed: 0,
        })
    }

    /// `git diff-index` of the working tree against the commit, of `path`
    /// or of every file, with `options`: it reads Git's index without
    /// refreshing it, which `git diff` would write.
    fn diff(
        &self,
        options: &[&str],
        path: Option<&str>,
        stop: &Stop,
    ) -> io::Result<(Vec<u8>, bool)> {
        let pathspec = path.map(|path| format!(":(literal){path}"));
        let mut args = vec![
            "diff-index",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ];
        args.extend(options);
        args.extend([self.base.as_str(), "--"]);
        args.extend(pathspec.as_deref());
        self.read(&args, stop)
    }

    /// Runs `git` with `args`, reading at most [`MAX_SHOWN`] of what it
    /// prints, and whether it printed more; `stop` ends it.
    fn read(&self, args: &[&str], stop: &Stop) -> io::Result<(Vec<u8>, bool)> {
        let (mut command, _hooks) = restricted(&self.top)?;
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(io::Error::other("git has no output"));
        };
        thread::scope(|scope| {
            let out = scope.spawn(move || {
                let mut out = Vec::new();
                stdout
                    .take(MAX_SHOWN as u64 + 1)
                    .read_to_end(&mut out)
                    .map(|_| out)
            });
            let err = scope.spawn(move || {
                let mut err = Vec::new();
                stderr.read_to_end(&mut err).map(|_| err)
            });
            while !out.is_finished() {
                if let Err(stopped) = stop.check() {
                    child.kill().ok();
                    child.wait().ok();
                    return Err(io::Error::other(stopped));
                }
                thread::sleep(Duration::from_millis(10));
            }
            let mut out = out
                .join()
                .map_err(|_| io::Error::other("git's output stopped"))??;
            let cut = out.len() > MAX_SHOWN;
            if cut {
                out.truncate(MAX_SHOWN);
                child.kill().ok();
            }
            let status = child.wait()?;
            let err = err
                .join()
                .map_err(|_| io::Error::other("git's errors stopped"))??;
            if status.success() || cut {
                Ok((out, cut))
            } else {
                Err(io::Error::other(format!("git: {}", text(&err).trim())))
            }
        })
    }
}

/// The changes of `git diff --raw -z` output, counted by the
/// `--numstat -z` output of the same comparison.
fn tracked(raw: &[u8], counts: &[u8]) -> Vec<Change> {
    // `<added>\t<removed>\t<name>`, `-` for a binary file's counts.
    let counted: HashMap<&[u8], (Option<u64>, Option<u64>)> = counts
        .split(|&byte| byte == 0)
        .filter_map(|record| {
            let mut fields = record.splitn(3, |&byte| byte == b'\t');
            let mut number = || text(fields.next()?).parse::<u64>().ok();
            let counts = (number(), number());
            Some((fields.next()?, counts))
        })
        .collect();
    let mut fields = raw
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let (Some(meta), Some(name)) = (fields.next(), fields.next()) {
        // `:<old mode> <new mode> <old id> <new id> <status>`
        let meta = text(meta);
        let meta: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, _, _, status] = meta[..] else {
            continue;
        };
        let counts = match counted.get(name) {
            Some(&counts) => counts,
            // Uncounted with its mode kept: a file Git's index hasn't caught
            // up with, whose content is the same.
            None if old_mode == new_mode => continue,
            None => (None, None),
        };
        let mode = |wanted| [old_mode, new_mode].contains(&wanted);
        let content = if mode("160000") {
            Content::Submodule
        } else if mode("120000") {
            Content::Link
        } else if let (Some(added), Some(removed)) = counts {
            Content::Text { added, removed }
        } else {
            Content::Binary
        };
        changes.push(Change {
            path: text(name),
            status: match status {
                "A" => Status::New,
                "D" => Status::Deleted,
                _ => Status::Changed,
            },
            content,
        });
    }
    changes
}

/// The lines of the new file at `path`, up to [`MAX_SHOWN`], each marked
/// added.
fn added_lines(path: &Path) -> io::Result<Shown> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SHOWN as u64 + 1)
        .read_to_end(&mut bytes)?;
    let cut = bytes.len() > MAX_SHOWN;
    bytes.truncate(MAX_SHOWN);
    let text = text(&bytes)
        .lines()
        .flat_map(|line| ["+", line, "\n"])
        .collect();
    Ok(Shown::Diff { text, cut })
}

/// How many lines `bytes` hold, a last one without a newline counted.
fn line_count(bytes: &[u8]) -> u64 {
    let newlines = memchr::memchr_iter(b'\n', bytes).count();
    let unterminated = bytes.last().is_some_and(|&byte| byte != b'\n');
    (newlines + usize::from(unterminated)) as u64
}

#[cfg(test)]
mod tests;
