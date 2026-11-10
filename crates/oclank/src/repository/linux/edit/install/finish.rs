//! Finishing an installed change: every directory whose entries changed is
//! synced, deepest first, the session's observation advances to the
//! installed object, and the result names what changed.

use oclank_core::tools::{InstallFailure, WriteTool};

use super::super::super::observations::Observation;
use super::super::{Found, PreparedEdit};
use super::place::finishing;
use crate::filesystem::identity::context::descendants::ContextDirectory;

impl PreparedEdit {
    /// Syncs every directory whose entries changed, deepest first, then
    /// advances the observation; the contents are verified at the name by
    /// now, so a failure only leaves their durability unproven.
    pub(super) fn finish(
        &self,
        directories: &[ContextDirectory<'_>],
        created: &[String],
    ) -> Result<String, InstallFailure> {
        let (deadline, never) = finishing();
        for directory in directories.iter().rev() {
            directory.sync(deadline, &never).map_err(|error| {
                self.installed_but(&format!("a directory sync failed: {error}"), created)
            })?;
        }
        if let Ok(mut observations) = self.reads.observations() {
            let installed = directories.last().and_then(|parent| {
                parent
                    .select_regular(self.file(), deadline, &never)
                    .ok()
                    .flatten()
                    .and_then(|selected| selected.retain().ok())
            });
            match installed {
                Some(object) => observations.record(
                    self.stored().to_owned(),
                    Observation::new(object, self.change.after.hash.clone()),
                ),
                None => observations.retire(self.stored()),
            }
        }
        Ok(with_note(&self.result(), created))
    }

    fn result(&self) -> String {
        let path = &self.requested;
        match (self.tool, &self.found) {
            (WriteTool::Edit, _) => format!(
                "Applied edit to {path}: {} removed, {} added.",
                counted(self.lines.0, "line"),
                counted(self.lines.1, "line")
            ),
            (WriteTool::Write, Found::Existing(_)) => {
                format!("Wrote {path} ({}).", counted(self.after.len(), "byte"))
            }
            (WriteTool::Write, Found::Absent { .. }) => {
                format!("Created {path} ({}).", counted(self.after.len(), "byte"))
            }
        }
    }
}

/// `n` of `unit`, pluralized.
fn counted(n: usize, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// The sentence naming the directories created, empty when there are none.
pub(super) fn created_note(created: &[String]) -> String {
    if created.is_empty() {
        String::new()
    } else {
        format!("Created directories: {}.", created.join(", "))
    }
}

pub(super) fn with_note(message: &str, created: &[String]) -> String {
    let note = created_note(created);
    if note.is_empty() {
        message.to_owned()
    } else {
        format!("{message} {note}")
    }
}
