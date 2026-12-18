//! What changed in a Git working tree since a commit, file by file, and
//! one file's change: what `/diff` shows of your folder, and `v` of a
//! writer's checkout. OpenClank runs
//! `git` itself, as for a writer's worktree, with no hook, filesystem
//! monitor, external diff or text conversion, and it writes nothing, not
//! even Git's index. A file's change is read up to [`MAX_SHOWN`].

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;

use super::worktree::{Worktree, git, names, restricted, run, text};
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
    /// What Git looks for in a submodule: only its commit in your folder,
    /// nothing in a writer's checkout.
    submodules: &'static str,
}

/// A changed file, its name from the working tree's top.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub status: Status,
    pub content: Content,
}

/// Whether a file is new, deleted or changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Changed,
    New,
    Deleted,
}

/// What kind of change a file holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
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
    /// The working tree that `dir` lies in against its last commit, or
    /// against nothing before the first one; `None` when `dir` isn't in
    /// one. The tree is looked for each time, so one made since counts.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't say.
    pub fn last_commit(dir: &Path) -> io::Result<Option<Self>> {
        let top = run(dir, ["rev-parse", "--show-toplevel"])?;
        if !top.status.success() {
            return Ok(None);
        }
        let top = PathBuf::from(text(&top.stdout).trim());
        let head = git(&top, ["rev-parse", "-q", "--verify", "HEAD^{commit}"]);
        let base = match head {
            Ok(head) => head,
            Err(_) => git(&top, ["hash-object", "-t", "tree", "--stdin"])?,
        };
        Ok(Some(Self {
            base: text(&base).trim().to_owned(),
            top,
            submodules: "--ignore-submodules=dirty",
        }))
    }

    /// A writer's checkout against the commit it started from, so its
    /// commits and its uncommitted work both count.
    #[must_use]
    pub fn checkout(tree: &Worktree) -> Self {
        Self {
            top: tree.path.clone(),
            base: tree.base.clone(),
            submodules: "--ignore-submodules=all",
        }
    }

    /// The files changed since the commit, new ones Git doesn't ignore
    /// included, by name. A submodule shows only when its commit changed:
    /// looking inside it would run the filters its own configuration sets.
    ///
    /// # Errors
    ///
    /// Returns why `git` couldn't list them, or that `stop` fired.
    pub fn changes(&self, stop: &Stop) -> io::Result<Vec<Change>> {
        let raw = self.diff(&["--raw", "-z"], stop)?;
        let counts = self.diff(&["--numstat", "-z"], stop)?;
        let others = ["ls-files", "-z", "--others", "--exclude-standard"];
        let untracked = self.read(&others, None, stop)?;
        let mut changes = tracked(&raw, &counts);
        for name in names(&untracked) {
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
            Content::Text { .. } | Content::Large(_) | Content::Link | Content::Submodule => {
                let pathspec = format!(":(literal){}", change.path);
                let (diff, cut) = self.diff_cut(&["-p", "--", &pathspec], stop)?;
                if !diff.is_empty() || change.status != Status::New {
                    return Ok(Shown::Diff {
                        text: text(&diff),
                        cut,
                    });
                }
                // Git compares only what it tracks; a new file it doesn't is
                // read here, and a link is never followed.
                if change.content == Content::Link {
                    fs::read_link(path)
                        .map(|target| Shown::Link(target.display().to_string()))
                        .or_else(missing)
                } else {
                    added_lines(&path).or_else(missing)
                }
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
        // Only its start, for a file too large to count.
        let bytes = if meta.len() > MAX_SHOWN as u64 {
            drained(File::open(&full)?.take(BINARY_WITHIN as u64))?
        } else {
            fs::read(&full)?
        };
        if bytes.iter().take(BINARY_WITHIN).any(|&byte| byte == 0) {
            return Ok(Content::Binary);
        }
        if meta.len() > MAX_SHOWN as u64 {
            return Ok(Content::Large(meta.len()));
        }
        Ok(Content::Text {
            added: line_count(&bytes),
            removed: 0,
        })
    }

    /// The whole of `git diff-index` of the working tree against the
    /// commit, with `args`: it reads Git's index without refreshing it,
    /// which `git diff` would write.
    fn diff(&self, args: &[&str], stop: &Stop) -> io::Result<Vec<u8>> {
        self.read(&self.diff_args(args), None, stop)
    }

    /// As [`Self::diff`], up to [`MAX_SHOWN`] in whole lines, and whether
    /// there was more.
    fn diff_cut(&self, args: &[&str], stop: &Stop) -> io::Result<(Vec<u8>, bool)> {
        let mut diff = self.read(&self.diff_args(args), Some(MAX_SHOWN), stop)?;
        let cut = whole_lines(&mut diff);
        Ok((diff, cut))
    }

    fn diff_args<'a>(&'a self, args: &[&'a str]) -> Vec<&'a str> {
        let mut all = vec![
            "diff-index",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            self.submodules,
            &self.base,
        ];
        all.extend(args);
        all
    }

    /// What `git` with `args` prints, up to one byte past `limit` when
    /// there is one; `stop` ends it.
    fn read(&self, args: &[&str], limit: Option<usize>, stop: &Stop) -> io::Result<Vec<u8>> {
        let (mut command, _hooks) = restricted(&self.top)?;
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(io::Error::other("git has no output"));
        };
        let bound = limit.map_or(u64::MAX, |limit| limit as u64 + 1);
        let out = thread::spawn(move || drained(stdout.take(bound)));
        let err = thread::spawn(move || drained(stderr));
        // A helper Git starts can hold its output open after Git is gone, so
        // a stop doesn't wait on the readers.
        let finished = |reader: &JoinHandle<_>, child: &mut Child| {
            while !reader.is_finished() {
                if let Err(stopped) = stop.check() {
                    child.kill().ok();
                    child.wait().ok();
                    return Err(io::Error::other(stopped));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        };
        finished(&out, &mut child)?;
        let out = joined(out)?;
        let cut = limit.is_some_and(|limit| out.len() > limit);
        if cut {
            child.kill().ok();
        }
        finished(&err, &mut child)?;
        let err = joined(err)?;
        if child.wait()?.success() || cut {
            Ok(out)
        } else {
            Err(io::Error::other(format!("git: {}", text(&err).trim())))
        }
    }
}

/// Everything `reader` gives.
fn drained(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map(|_| bytes)
}

/// What a finished reader's thread read.
fn joined(reader: JoinHandle<io::Result<Vec<u8>>>) -> io::Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| io::Error::other("git's output stopped"))?
}

/// Cuts `bytes` to the whole lines within [`MAX_SHOWN`] when they run past
/// it, so no configured key is cut and missed by redaction; whether they
/// were cut.
fn whole_lines(bytes: &mut Vec<u8>) -> bool {
    if bytes.len() <= MAX_SHOWN {
        return false;
    }
    let end = memchr::memrchr(b'\n', &bytes[..MAX_SHOWN]).map_or(0, |at| at + 1);
    bytes.truncate(end);
    true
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
    let mut bytes = drained(File::open(path)?.take(MAX_SHOWN as u64 + 1))?;
    let cut = whole_lines(&mut bytes);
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
