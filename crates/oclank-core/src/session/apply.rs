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
    Applied, AppliedFile, ApplyFailed, Checkout, Discarded, FileAtEnd, FileBefore, RecordBody,
    SessionId, Spending, TurnEnd, TurnFiles, TurnFinished, TurnStarted, Usage,
};
use crate::tools::FileTools;
use crate::workspace::Location;
use crate::workspace::worktree::Worktree;

/// A file an apply writes, with what it held before; `None` when absent.
pub(super) struct Original {
    pub(super) location: Location,
    pub(super) bytes: Option<Vec<u8>>,
}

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
        self.append_synced(RecordBody::Applied(Applied {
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
        let at_end = applied
            .iter()
            .zip(&originals)
            .map(|(file, original)| FileAtEnd {
                op: file.op,
                hash: regular(original.location.path())
                    .map(|bytes| ContentHash::of(&bytes).as_str().to_owned()),
            })
            .collect();
        self.end_apply(turn, at_end)?;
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
    fn ended_checkout(&self, child: SessionId) -> Option<(String, Checkout)> {
        let mut found = None;
        let mut reported = false;
        // The turn of its apply, while the apply stands.
        let mut applied_in = None;
        let mut turn = 0;
        for record in &self.records {
            match &record.body {
                RecordBody::Delegated(delegated) if delegated.child == child => {
                    found = delegated.label.clone().zip(delegated.checkout.clone());
                }
                RecordBody::AgentReport(report) if report.child == child => reported = true,
                RecordBody::TurnStarted(started) => turn = started.turn,
                RecordBody::Applied(applied) if applied.child == child => applied_in = Some(turn),
                // A failed apply, all put back, leaves the work in its
                // checkout to try again.
                RecordBody::ApplyFailed(failed)
                    if failed.child == child && failed.unrestored.is_empty() =>
                {
                    applied_in = None;
                }
                RecordBody::Discarded(discarded) if discarded.child == child => return None,
                _ => {}
            }
        }
        found.filter(|(_, checkout)| {
            reported && applied_in.is_none() && Path::new(&checkout.path).exists()
        })
    }

    /// The writers whose work is still in their checkouts, each in a line.
    pub(super) fn checkouts_left(&self) -> Vec<String> {
        let mut left = Vec::new();
        for record in &self.records {
            if let RecordBody::AgentReport(report) = &record.body
                && !report.files.is_empty()
                && let Some((label, checkout)) = self.ended_checkout(report.child)
            {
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
    fn originals(&self, tree: &Worktree, files: &[String]) -> Result<Vec<Original>, String> {
        let tools = self
            .files
            .as_ref()
            .ok_or("this session has no file tools")?;
        let workspace = tools.workspace();
        let changed = tree.conflicts(files).map_err(|error| error.to_string())?;
        if !changed.is_empty() {
            return Err(format!(
                "in your folder, {} changed since it started",
                changed.join(", ")
            ));
        }
        files
            .iter()
            .map(|file| {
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
                let bytes = match fs::symlink_metadata(location.path()) {
                    Ok(meta) if meta.is_file() => Some(
                        fs::read(location.path())
                            .map_err(|error| format!("{file} can't be read ({error})"))?,
                    ),
                    Ok(_) => return Err(format!("{file} isn't a file in your folder")),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(format!("{file} can't be read ({error})")),
                };
                Ok(Original { location, bytes })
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
                    .save_preimage(op, bytes)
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

/// Puts back every file of a failed apply: the ones that couldn't be, as
/// paths are shown, each with why.
pub(super) fn put_back(originals: &[Original]) -> Vec<String> {
    originals
        .iter()
        .filter_map(|original| {
            let path = original.location.path();
            let done = match &original.bytes {
                Some(bytes) => FileTools::restore(path, bytes),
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

/// The content of the regular file at `path`, never through a link; `None`
/// for any other kind of file or none.
fn regular(path: &Path) -> Option<Vec<u8>> {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file())
        .then(|| fs::read(path).ok())
        .flatten()
}
