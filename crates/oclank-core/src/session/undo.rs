//! `/undo` (D77): puts back the files the newest turn not yet undone
//! changed with `edit` or `write`, from the copies kept before the turn's
//! first change of each, and deletes the files it created. It reads only
//! the records and the copies, so it works after a resume or a compaction.
//! One confirmation names the files that changed after the turn ended;
//! otherwise it acts at once. It runs only between turns.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::{Refusal, Session, SessionError};
use crate::frontend::EventKind;
use crate::hash::ContentHash;
use crate::record::{FileAtEnd, Op, Record, RecordBody, Seq, ToolStatus, Undone};
use crate::tools::FileTools;
use crate::workspace::{Location, Workspace};

const NOTHING: &str = "Nothing to undo.";

/// What `/undo` says while a turn runs.
const RUNNING: &str = "Stop the turn first (Ctrl-C), then /undo.";

/// The most characters of a turn's first input that name the turn.
const TITLE_CHARS: usize = 40;

/// A turn that changed files, as its records tell it.
#[derive(Default)]
struct ChangedTurn {
    turn: u32,
    /// Its first input, shortened.
    input: String,
    /// Each `edit` or `write` that may have changed a file, in order, with
    /// the path it named.
    writes: Vec<(Op, String)>,
    /// What its files held at its end; `None` when no end was recorded.
    at_end: Option<Vec<FileAtEnd>>,
    commands: u32,
}

/// A file to put back.
struct Target {
    location: Location,
    /// What it held before the turn; `None` when it was absent.
    before: Option<Vec<u8>>,
    /// Whether it exists now.
    exists: bool,
    /// Whether it changed after the turn ended, or the end is unknown.
    changed: bool,
}

impl Session {
    /// Undoes the newest turn not yet undone, asking first, unless
    /// `confirmed`, when a file changed after it ended.
    pub(super) fn undo(&mut self, confirmed: bool, running: bool) -> Result<(), SessionError> {
        if running {
            return self.refuse(Refusal::Undo, RUNNING);
        }
        let Some(files) = self.files.clone() else {
            return self.refuse(Refusal::Undo, NOTHING);
        };
        let Some(turn) = newest_changed(&self.records) else {
            return self.refuse(Refusal::Undo, NOTHING);
        };
        let (targets, skipped) = self.targets(files.workspace(), &turn);
        if !confirmed && targets.iter().any(|target| target.changed) {
            self.emit(EventKind::UndoAsks(confirmation(&turn, &targets, &skipped)));
            return Ok(());
        }
        let mut restored = Vec::new();
        let mut deleted = Vec::new();
        let mut failed = Vec::new();
        for target in &targets {
            let path = target.location.path();
            let (done, list) = match &target.before {
                Some(bytes) => (FileTools::restore(path, bytes), &mut restored),
                None => (remove(path), &mut deleted),
            };
            match done {
                Ok(()) => list.push(target.location.shown().to_owned()),
                Err(error) => {
                    failed.push(format!("{} ({})", target.location.shown(), error.kind()));
                }
            }
        }
        if !failed.is_empty() {
            return self.refuse(
                Refusal::Undo,
                &format!(
                    "Turn {} is only partly undone: {} could not be changed. Fix the cause and run /undo again.",
                    turn.turn,
                    failed.join(", ")
                ),
            );
        }
        self.append(RecordBody::Undone(Undone {
            turn: turn.turn,
            input: turn.input,
            restored,
            deleted,
            skipped,
            commands: turn.commands,
        }))?;
        Ok(())
    }

    /// The files `turn` changed that are not back as they were before it,
    /// once each, and those left as they are, with why.
    fn targets(&self, workspace: &Workspace, turn: &ChangedTurn) -> (Vec<Target>, Vec<String>) {
        let absent: HashSet<Op> = self
            .records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::FileAbsent(absent) => Some(absent.op),
                _ => None,
            })
            .collect();
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        let mut skipped = Vec::new();
        for (op, requested) in &turn.writes {
            let location = match workspace.locate(requested) {
                Ok(location) => location,
                Err(error) => {
                    skipped.push(format!("{requested} ({})", error.kind()));
                    continue;
                }
            };
            if !seen.insert(location.path().to_owned()) {
                continue;
            }
            let shown = location.shown();
            let before = if absent.contains(op) {
                None
            } else if let Ok(bytes) = self.writer.preimage(*op) {
                Some(bytes)
            } else {
                skipped.push(format!("{shown} (what it held before wasn't kept)"));
                continue;
            };
            let now = match current(&workspace.root().join(requested), location.path()) {
                Ok(now) => now,
                Err(why) => {
                    skipped.push(format!("{shown} ({why})"));
                    continue;
                }
            };
            if before == now {
                continue;
            }
            let hash_now = now
                .as_deref()
                .map(|bytes| ContentHash::of(bytes).as_str().to_owned());
            let changed = turn.at_end.as_ref().is_none_or(|files| {
                files
                    .iter()
                    .find(|file| file.op == *op)
                    .is_none_or(|file| file.hash != hash_now)
            });
            targets.push(Target {
                location,
                before,
                exists: now.is_some(),
                changed,
            });
        }
        (targets, skipped)
    }
}

/// The newest turn whose `edit` or `write` calls may have changed a file
/// and that no undo has put back.
fn newest_changed(records: &[Record]) -> Option<ChangedTurn> {
    let mut inputs: HashMap<Seq, &str> = HashMap::new();
    let mut turns: BTreeMap<u32, ChangedTurn> = BTreeMap::new();
    let mut current = None;
    let mut started: HashMap<Op, (u32, String)> = HashMap::new();
    let mut undone = HashSet::new();
    for record in records {
        match &record.body {
            RecordBody::UserInput(input) => {
                inputs.insert(record.seq, &input.text);
            }
            RecordBody::TurnStarted(start) => {
                current = Some(start.turn);
                let input = start
                    .inputs
                    .first()
                    .and_then(|seq| inputs.get(seq))
                    .map_or_else(String::new, |text| title(text));
                turns.insert(
                    start.turn,
                    ChangedTurn {
                        turn: start.turn,
                        input,
                        ..ChangedTurn::default()
                    },
                );
            }
            RecordBody::ToolIntent(intent) => {
                let Some(turn) = current.and_then(|turn| turns.get_mut(&turn)) else {
                    continue;
                };
                match intent.tool.as_str() {
                    "edit" | "write" => {
                        if let Some(path) = intent.args.get("path").and_then(Value::as_str) {
                            started.insert(intent.op, (turn.turn, path.to_owned()));
                        }
                    }
                    "shell" => turn.commands += 1,
                    _ => {}
                }
            }
            // An interrupted write may have completed.
            RecordBody::ToolOutcome(outcome)
                if matches!(outcome.status, ToolStatus::Ok | ToolStatus::Interrupted) =>
            {
                if let Some((turn, path)) = started.remove(&outcome.op)
                    && let Some(turn) = turns.get_mut(&turn)
                {
                    turn.writes.push((outcome.op, path));
                }
            }
            RecordBody::TurnFiles(files) => {
                if let Some(turn) = turns.get_mut(&files.turn) {
                    turn.at_end = Some(files.files.clone());
                }
            }
            RecordBody::Undone(done) => {
                undone.insert(done.turn);
            }
            _ => {}
        }
    }
    turns
        .into_values()
        .rev()
        .find(|turn| !turn.writes.is_empty() && !undone.contains(&turn.turn))
}

/// What the file at `requested`, resolved to `path`, holds now; `None` when
/// it is absent, and why it is left as it is when it is now a link or not
/// a file.
fn current(requested: &Path, path: &Path) -> Result<Option<Vec<u8>>, String> {
    if fs::symlink_metadata(requested).is_ok_and(|metadata| metadata.is_symlink()) {
        return Err("it is now a link".to_owned());
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err("it is now not a file".to_owned()),
        Ok(_) => fs::read(path)
            .map(Some)
            .map_err(|error| error.kind().to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.kind().to_string()),
    }
}

/// Deletes the file at `path`, which may already be gone.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The first line of `text`, cut to [`TITLE_CHARS`].
fn title(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= TITLE_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// What the confirmation asks: the turn, and each file whose changes since
/// would be lost, or every file when the turn's end is unknown.
fn confirmation(turn: &ChangedTurn, targets: &[Target], skipped: &[String]) -> String {
    let known = turn.at_end.is_some();
    let head = if known {
        "These files changed after it; those changes will be lost:"
    } else {
        "Its end wasn't recorded, so what changed after it can't be told; any change since to these files will be lost:"
    };
    let mut text = format!("Undo turn {} (\"{}\")? {head}", turn.turn, turn.input);
    for target in targets.iter().filter(|target| target.changed) {
        let what = match (&target.before, target.exists) {
            (None, _) if known => "created by the turn, then changed; will be deleted",
            (None, _) => "created by the turn; will be deleted",
            (Some(_), false) => "deleted; will come back",
            (Some(_), true) if known => "changed",
            (Some(_), true) => "will be restored",
        };
        // Writing to a `String` cannot fail.
        writeln!(text).ok();
        write!(text, "  {}   {what}", target.location.shown()).ok();
    }
    for skipped in skipped {
        writeln!(text).ok();
        write!(text, "  {skipped}: left as it is").ok();
    }
    text
}
