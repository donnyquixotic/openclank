//! Bringing a writer's work back. Applying takes everything that differs
//! between the writer's checkout and the commit it started from, its
//! commits and uncommitted edits alike, into this session's folder as
//! uncommitted changes, all of it or none: Git builds and applies the
//! patch, every file must pass the file tools' write checks and still match
//! the starting commit here, and a failed write puts back what was already
//! written. The apply is a turn of its own, which `/undo` takes back, and
//! the checkout and branch go once everything has landed. Discarding
//! removes the checkout and branch. Both run between turns.

use std::fs;
use std::io;
use std::path::Path;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::hash::ContentHash;
use crate::record::{
    Applied, AppliedFile, ApplyFailed, ApplyStarted, Checkout, Discarded, FileAtEnd, FileBefore,
    RecordBody, SessionId, Spending, TurnEnd, TurnFiles, TurnFinished, TurnStarted, Usage,
};
use crate::tools::FileTools;
use crate::workspace::Location;
use crate::workspace::worktree::{Touched, Worktree};

/// A file an apply writes, with what it held before: its content and
/// permissions, or `None` when absent.
pub(super) struct Original {
    pub(super) location: Location,
    pub(super) bytes: Option<Vec<u8>>,
    pub(super) permissions: Option<fs::Permissions>,
    /// Whether the writer changed its executable bit, which the apply
    /// then carries; otherwise its permissions stay as they were.
    pub(super) mode_changed: bool,
}

/// What an apply or a quit calls a team's work by.
const TEAM: &str = "the team";

impl Session {
    /// Applies each writer's work asked for, now that no turn runs.
    pub(super) fn apply_if_asked(&mut self) -> Result<(), SessionError> {
        for child in std::mem::take(&mut self.apply_asked) {
            self.apply_agent(child)?;
        }
        Ok(())
    }

    /// Applies the work of the writer `child`, which has ended, to this
    /// session's folder, all of it or none, saying why when none.
    pub(super) fn apply_agent(&mut self, child: SessionId) -> Result<(), SessionError> {
        let Some((label, checkout)) = self.ended_checkout(child) else {
            return self.refuse(Refusal::Apply, "That agent has no checkout to apply.");
        };
        let tree = Worktree::at(Path::new(&checkout.path), &checkout.branch, &checkout.base);
        let kept = format!(
            "Its work is still in its checkout at {} on branch {}.",
            checkout.path, checkout.branch
        );
        let (patch, files) = match tree.patch() {
            Ok(patch) => patch,
            Err(error) => {
                let text = format!("Nothing of {label}'s was applied: {error}. {kept}");
                return self.refuse(Refusal::Apply, &text);
            }
        };
        let originals = match self.originals(&tree, &files) {
            Ok(originals) => originals,
            Err(why) => {
                let text = format!(
                    "Nothing of {label}'s was applied: {why}. {kept} Commit there and merge the branch, or copy from its folder."
                );
                return self.refuse(Refusal::Apply, &text);
            }
        };
        let turn = self.fold()?.turn + 1;
        self.append(RecordBody::TurnStarted(TurnStarted {
            turn,
            inputs: Vec::new(),
            mode: self.mode(),
            model: self.implementer.binding(),
        }))?;
        let applied = self.record_originals(&originals)?;
        self.append_synced(RecordBody::ApplyStarted(ApplyStarted {
            child,
            label: label.clone(),
            files: applied.clone(),
        }))?;
        if let Err(error) = tree.apply(&patch) {
            let unrestored = put_back(&originals);
            let left = if unrestored.is_empty() {
                "Your folder is as it was.".to_owned()
            } else {
                format!(
                    "These couldn't be put back: {}; /undo tries them again.",
                    unrestored.join(", ")
                )
            };
            self.append(RecordBody::ApplyFailed(ApplyFailed { child, unrestored }))?;
            self.end_apply(turn, Vec::new())?;
            let text = format!("Nothing of {label}'s was applied: {error}. {left} {kept}");
            return self.refuse(Refusal::Apply, &text);
        }
        // `git apply` writes a file it changes anew; one whose mode the
        // writer kept keeps its own permissions, as an edit does. One it
        // removed has none to keep.
        let unkept: Vec<String> = originals
            .iter()
            .filter(|original| !original.mode_changed)
            .filter_map(|original| {
                let permissions = original.permissions.clone()?;
                match fs::set_permissions(original.location.path(), permissions) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        Some(format!("{} ({})", original.location.shown(), error.kind()))
                    }
                    _ => None,
                }
            })
            .collect();
        // A file that can't be read now has no entry, so `/undo` asks about
        // it, as a turn's does.
        let at_end = applied
            .iter()
            .zip(&originals)
            .filter_map(|(file, original)| {
                let hash = end_state(original.location.path()).ok()?;
                Some(FileAtEnd { op: file.op, hash })
            })
            .collect();
        self.append(RecordBody::Applied(Applied {
            child,
            label: label.clone(),
            files: applied.into_iter().map(|file| file.path).collect(),
        }))?;
        self.end_apply(turn, at_end)?;
        if !unkept.is_empty() {
            let text = format!(
                "{label}'s changes were applied, but these files' permissions couldn't be kept: {}.",
                unkept.join(", ")
            );
            self.refuse(Refusal::Apply, &text)?;
        }
        if let Err(error) = tree.remove() {
            let text = format!(
                "{label}'s changes were applied, but its checkout at {} couldn't be removed: {error}.",
                checkout.path
            );
            return self.refuse(Refusal::Apply, &text);
        }
        Ok(())
    }

    /// Removes the checkout and branch of the writer `child`, which has
    /// ended, its uncommitted work included.
    pub(super) fn discard_agent(&mut self, child: SessionId) -> Result<(), SessionError> {
        let Some((label, checkout)) = self.ended_checkout(child) else {
            return self.refuse(Refusal::Apply, "That agent has no checkout to discard.");
        };
        let tree = Worktree::at(Path::new(&checkout.path), &checkout.branch, &checkout.base);
        match tree.remove() {
            Ok(()) => {
                self.append(RecordBody::Discarded(Discarded { child }))?;
                Ok(())
            }
            Err(error) => {
                let text = format!("{label}'s checkout couldn't be discarded: {error}.");
                self.refuse(Refusal::Apply, &text)
            }
        }
    }

    /// The label and checkout of the writer `child`, once it has reported
    /// and its work was neither applied nor discarded.
    pub(super) fn ended_checkout(&self, child: SessionId) -> Option<(String, Checkout)> {
        let mut found = None;
        let mut reported = false;
        for record in &self.records {
            match &record.body {
                RecordBody::Delegated(delegated) if delegated.child == child => {
                    let label = if delegated.teammate {
                        Some(TEAM.to_owned())
                    } else {
                        delegated.label.clone()
                    };
                    found = label.zip(delegated.checkout.clone());
                }
                RecordBody::AgentReport(report) if report.child == child => reported = true,
                RecordBody::Applied(applied) if applied.child == child => return None,
                RecordBody::Discarded(discarded) if discarded.child == child => return None,
                _ => {}
            }
        }
        // An apply that failed or was cut short leaves its checkout.
        found.filter(|(_, checkout)| reported && Path::new(&checkout.path).exists())
    }

    /// The writers whose work is still in their checkouts, each in a line;
    /// a team's checkout once.
    pub(super) fn checkouts_left(&self) -> Vec<String> {
        let mut left = Vec::new();
        let mut named = Vec::new();
        for record in &self.records {
            if let RecordBody::AgentReport(report) = &record.body
                && !report.files.is_empty()
                && let Some((label, checkout)) = self.ended_checkout(report.child)
                && !named.contains(&checkout.path)
            {
                named.push(checkout.path.clone());
                let label = if label == TEAM { "The team" } else { &label };
                left.push(format!(
                    "{label}'s changes are still in its checkout at {} on branch {}: /tasks applies or discards them.",
                    checkout.path, checkout.branch
                ));
            }
        }
        left
    }

    /// Names the writers whose work is still in their checkouts.
    pub(super) fn name_checkouts_left(&mut self) -> Result<(), SessionError> {
        for line in self.checkouts_left() {
            self.refuse(Refusal::Checkouts, &line)?;
        }
        Ok(())
    }

    /// What each of `files` holds in this session's folder, once every one
    /// passes the file tools' write checks and still matches the commit
    /// the checkout started from; otherwise why not.
    fn originals(&self, tree: &Worktree, files: &[Touched]) -> Result<Vec<Original>, String> {
        let tools = self
            .files
            .as_ref()
            .ok_or("this session has no file tools")?;
        let workspace = tools.workspace();
        let names: Vec<String> = files.iter().map(|file| file.name.clone()).collect();
        let changed = tree.conflicts(&names).map_err(|error| error.to_string())?;
        if !changed.is_empty() {
            return Err(format!(
                "in your folder, {} changed since it started",
                changed.join(", ")
            ));
        }
        files
            .iter()
            .map(|touched| {
                let file = &touched.name;
                let requested = tree.repository.join(file);
                let location = workspace
                    .locate(&requested.to_string_lossy())
                    .map_err(|error| format!("{file} can't be reached ({error})"))?;
                if !location.inside()
                    || workspace.is_protected(&location)
                    || workspace.is_excluded(&location, self.rules.exclusions())
                {
                    return Err(format!("{file} is one the file tools don't write"));
                }
                let (bytes, permissions) = match fs::symlink_metadata(location.path()) {
                    Ok(meta) if meta.is_file() => (
                        Some(
                            fs::read(location.path())
                                .map_err(|error| format!("{file} can't be read ({error})"))?,
                        ),
                        Some(meta.permissions()),
                    ),
                    Ok(_) => return Err(format!("{file} isn't a file in your folder")),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (None, None),
                    Err(error) => return Err(format!("{file} can't be read ({error})")),
                };
                Ok(Original {
                    location,
                    bytes,
                    permissions,
                    mode_changed: touched.mode_changed,
                })
            })
            .collect()
    }

    /// Keeps what each file held before, as an edit does, so `/undo`
    /// puts it back.
    fn record_originals(
        &mut self,
        originals: &[Original],
    ) -> Result<Vec<AppliedFile>, SessionError> {
        let mut applied = Vec::with_capacity(originals.len());
        for original in originals {
            let op = self.writer.next_seq();
            if let Some(bytes) = &original.bytes {
                self.writer
                    .save_preimage(op, bytes, original.permissions.clone())
                    .map_err(crate::record::StoreError::from)?;
            }
            self.append_synced(RecordBody::FileBefore(FileBefore {
                op,
                path: original.location.path().display().to_string(),
                existed: original.bytes.is_some(),
            }))?;
            applied.push(AppliedFile {
                op,
                path: original.location.shown().to_owned(),
            });
        }
        Ok(applied)
    }

    /// Ends the apply's turn, with what its files held at the end.
    fn end_apply(&mut self, turn: u32, files: Vec<FileAtEnd>) -> Result<(), SessionError> {
        if !files.is_empty() {
            self.append(RecordBody::TurnFiles(TurnFiles { turn, files }))?;
        }
        self.append(RecordBody::TurnFinished(TurnFinished {
            turn,
            reason: TurnEnd::Completed,
            steps: 0,
            usage: Usage::default(),
            cost_usd: Spending::default(),
        }))?;
        Ok(())
    }
}

/// Puts back every file of a failed apply as it was, content and
/// permissions alike, and deletes the ones it added: the ones that
/// couldn't be, as paths are shown, each with why.
pub(super) fn put_back(originals: &[Original]) -> Vec<String> {
    originals
        .iter()
        .filter_map(|original| {
            let path = original.location.path();
            let done = match &original.bytes {
                Some(bytes) => FileTools::restore(path, bytes, original.permissions.clone()),
                None => match fs::remove_file(path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                },
            };
            done.err()
                .map(|error| format!("{} ({})", original.location.shown(), error.kind()))
        })
        .collect()
}

/// The hash of the regular file at `path`, never through a link, or
/// `None` when absent; an error when it can't be read, or isn't a file.
fn end_state(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            Ok(Some(ContentHash::of(&fs::read(path)?).as_str().to_owned()))
        }
        Ok(_) => Err(io::Error::other("not a file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
