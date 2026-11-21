//! `/undo`: puts back the files the newest turn not yet undone
//! changed with `edit` or `write`, from the copies kept before the turn's
//! first change of each, and deletes the files it created. It reads only
//! the records and the copies, so it works after a resume or a compaction.
//! One confirmation names the files that changed after the turn ended;
//! otherwise it acts at once. It runs only between turns.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Refusal, Session, SessionError};
use crate::frontend::EventKind;
use crate::hash::ContentHash;
use crate::record::{
    ApplyStarted, FileAtEnd, FileBefore, Op, Record, RecordBody, Seq, SessionId, ToolStatus, Undone,
};
use crate::tools::FileTools;
use crate::workspace::worktree::Worktree;
use crate::workspace::{Location, Workspace};

const NOTHING: &str = "Nothing to undo.";

/// What `/undo` says while a turn runs.
const RUNNING: &str = "Stop the turn first (Ctrl-C), then /undo.";

/// What an answer about a turn that is no longer the newest gets.
const STALE: &str = "That question was about another turn, so nothing was undone; run /undo again.";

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
    /// The agents it delegated to, in order.
    agents: Vec<String>,
    /// For an apply, the writer's checkout and the files its starting
    /// commit had, which Git puts back as the commit has them, mode
    /// included.
    restore: Option<(Worktree, Vec<String>)>,
}

impl ChangedTurn {
    /// Takes in the apply this turn is: its files are its writes, and Git
    /// puts back the ones the starting commit had, from `checkout`.
    fn apply(&mut self, applied: &ApplyStarted, checkout: Option<&Worktree>) {
        self.input = format!("applying {}'s changes", applied.label);
        self.restore = checkout.map(|tree| {
            let committed = applied
                .files
                .iter()
                .filter_map(|file| file.committed.clone())
                .collect();
            (tree.clone(), committed)
        });
        self.writes.extend(
            applied
                .files
                .iter()
                .map(|file| (file.op, file.path.clone())),
        );
    }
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

/// What becomes of a turn's files, each as results show it.
#[derive(Default)]
struct Plan {
    targets: Vec<Target>,
    /// Left as they are for good, each with why.
    skipped: Vec<String>,
    /// Not changeable now, each with why; the turn stays undoable.
    failed: Vec<String>,
}

/// One of the turn's files, before anything is changed.
enum Found {
    Target(Target),
    /// Already as it was before the turn.
    Back,
    Skipped(String),
    Failed(String),
}

impl Session {
    /// Undoes the newest turn not yet undone, asking first when a file
    /// changed after it ended, unless `confirmed` names that turn. An answer
    /// about a turn that is no longer the newest is refused.
    pub(super) fn undo(
        &mut self,
        confirmed: Option<u32>,
        running: bool,
    ) -> Result<(), SessionError> {
        if running {
            return self.refuse(Refusal::Undo, RUNNING);
        }
        let Some(files) = self.files.clone() else {
            return self.refuse(Refusal::Undo, NOTHING);
        };
        let Some(turn) = newest_changed(&self.records) else {
            return self.refuse(Refusal::Undo, NOTHING);
        };
        let Plan {
            targets,
            skipped,
            mut failed,
        } = self.undo_plan(files.workspace(), &turn);
        if confirmed.is_some_and(|confirmed| confirmed != turn.turn) {
            return self.refuse(Refusal::Undo, STALE);
        }
        if confirmed.is_none() && targets.iter().any(|target| target.changed) {
            self.emit(EventKind::UndoAsks {
                turn: turn.turn,
                text: confirmation(&turn, &targets, &skipped, &failed),
            });
            return Ok(());
        }
        let mut restored = Vec::new();
        let mut deleted = Vec::new();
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
        if let Some((tree, files)) = &turn.restore
            && let Err(error) = tree.restore(files)
        {
            failed.push(format!("{} ({error})", files.join(", ")));
        }
        self.append(RecordBody::Undone(Undone {
            turn: turn.turn,
            input: turn.input,
            restored,
            deleted,
            skipped,
            failed,
            commands: turn.commands,
            agents: turn.agents,
        }))?;
        Ok(())
    }

    /// What becomes of each file `turn` changed, once each.
    fn undo_plan(&self, workspace: &Workspace, turn: &ChangedTurn) -> Plan {
        let recorded: HashMap<Op, &FileBefore> = self
            .records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::FileBefore(before) => Some((before.op, before)),
                _ => None,
            })
            .collect();
        let mut seen = HashSet::new();
        let mut plan = Plan::default();
        for (op, requested) in &turn.writes {
            let recorded = recorded.get(op).copied();
            // The path the change resolved to; a turn from the build before
            // `/undo` recorded none, so its path as the model named it.
            let path = recorded.map_or_else(
                || workspace.root().join(requested),
                |before| PathBuf::from(&before.path),
            );
            if through_link(&path) {
                plan.skipped.push(format!(
                    "{requested} (it or a directory above it is now a link)"
                ));
                continue;
            }
            let location = match workspace.locate(&path.to_string_lossy()) {
                Ok(location) => location,
                Err(error) => {
                    plan.failed.push(format!("{requested} ({})", error.kind()));
                    continue;
                }
            };
            if !seen.insert(location.path().to_owned()) {
                continue;
            }
            let shown = location.shown().to_owned();
            match self.find(location, *op, recorded, turn) {
                Found::Target(target) => plan.targets.push(target),
                Found::Back => {}
                Found::Skipped(why) => plan.skipped.push(format!("{shown} ({why})")),
                Found::Failed(why) => plan.failed.push(format!("{shown} ({why})")),
            }
        }
        plan
    }

    /// What becomes of the file at `location`, which the turn first changed
    /// with `op`, as `recorded` found it before.
    fn find(
        &self,
        location: Location,
        op: Op,
        recorded: Option<&FileBefore>,
        turn: &ChangedTurn,
    ) -> Found {
        let before = match recorded {
            Some(before) if !before.existed => None,
            _ => match self.writer.preimage(op) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Found::Skipped("what it held before wasn't kept".to_owned());
                }
                Err(error) => return Found::Failed(error.kind().to_string()),
            },
        };
        let now = match fs::symlink_metadata(location.path()) {
            Ok(metadata) if !metadata.is_file() => {
                return Found::Skipped("it is now not a file".to_owned());
            }
            Ok(_) => match fs::read(location.path()) {
                Ok(bytes) => Some(bytes),
                Err(error) => return Found::Failed(error.kind().to_string()),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Found::Failed(error.kind().to_string()),
        };
        if before == now {
            return Found::Back;
        }
        let hash_now = now
            .as_deref()
            .map(|bytes| ContentHash::of(bytes).as_str().to_owned());
        let changed = turn.at_end.as_ref().is_none_or(|files| {
            files
                .iter()
                .find(|file| file.op == op)
                .is_none_or(|file| file.hash != hash_now)
        });
        Found::Target(Target {
            location,
            before,
            exists: now.is_some(),
            changed,
        })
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
    let mut checkouts: HashMap<SessionId, Worktree> = HashMap::new();
    for record in records {
        match &record.body {
            RecordBody::Delegated(delegated) => {
                if let Some(checkout) = &delegated.checkout {
                    let path = Path::new(&checkout.path);
                    checkouts.insert(
                        delegated.child,
                        Worktree::at(path, &checkout.branch, &checkout.base),
                    );
                }
            }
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
                    "delegate" => turn.agents.extend(
                        intent
                            .args
                            .get("agent")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    ),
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
            // A failed apply put back in full leaves nothing to undo.
            RecordBody::ApplyFailed(failed) if failed.unrestored.is_empty() => {
                if let Some(turn) = current.and_then(|turn| turns.get_mut(&turn)) {
                    turn.writes.clear();
                }
            }
            // An apply is a turn of its own, whose writes are its files.
            RecordBody::ApplyStarted(applied) => {
                if let Some(turn) = current.and_then(|turn| turns.get_mut(&turn)) {
                    turn.apply(applied, checkouts.get(&applied.child));
                }
            }
            RecordBody::Undone(done) if done.failed.is_empty() => {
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

/// Whether `path`, or a directory above it, is a link now.
fn through_link(path: &Path) -> bool {
    path.ancestors()
        .any(|ancestor| fs::symlink_metadata(ancestor).is_ok_and(|metadata| metadata.is_symlink()))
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
fn confirmation(
    turn: &ChangedTurn,
    targets: &[Target],
    skipped: &[String],
    failed: &[String],
) -> String {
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
    for failed in failed {
        writeln!(text).ok();
        write!(text, "  {failed}: can't be changed now").ok();
    }
    text
}
