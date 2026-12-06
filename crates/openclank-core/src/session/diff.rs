//! `/diff`: the working tree's changes, shown to you and never sent to the
//! model. Git runs between turns with fixed arguments and no shell, so it
//! works the same under PowerShell, with no hook or filesystem monitor;
//! Ctrl-C stops it between files.

use std::io;
use std::path::Path;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::tools::OutputCollector;
use crate::workspace::worktree;

impl Session {
    /// Shows the working tree's changes when `/diff` asked for them.
    pub(super) async fn show_diff_if_asked(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        if !std::mem::take(&mut self.diff_asked) || self.quitting {
            return Ok(());
        }
        let Some(files) = self.files.as_ref().map(Arc::clone) else {
            self.emit(EventKind::Diff("There's no workspace here.".to_owned()));
            return Ok(());
        };
        let cancel = quit.child_token();
        let stop = cancel.clone();
        let redactor = Arc::clone(&self.redactor);
        let shown = self
            .on_worker(&cancel, move || {
                let mut output = OutputCollector::new(redactor);
                let changes = changes(files.workspace().root(), &stop, &mut |bytes| {
                    output.push(bytes);
                });
                changes.map(|()| output.finish().shown)
            })
            .await?;
        let text = match shown {
            Err(error) => error.to_string(),
            Ok(shown) if shown.is_empty() => "No changes.".to_owned(),
            Ok(shown) => shown,
        };
        self.emit(EventKind::Diff(text));
        Ok(())
    }
}

/// Gives `out` the changes of the repository `dir` is in, from its top:
/// against `HEAD`, or the empty tree before the first commit, then each
/// untracked file that isn't ignored, as an addition; until `stop` fires.
///
/// # Errors
///
/// Returns Git's error, as when `dir` is in no repository.
fn changes(dir: &Path, stop: &CancellationToken, out: &mut dyn FnMut(&[u8])) -> io::Result<()> {
    let top = worktree::git(dir, ["rev-parse", "--show-toplevel"])?;
    let top = Path::new(String::from_utf8_lossy(&top).trim()).to_owned();
    let base = match worktree::git(&top, ["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok(head) => head,
        // The empty tree, before the first commit.
        Err(_) => {
            worktree::run_with(&top, ["hash-object", "-t", "tree", "--stdin"], Some(b""))?.stdout
        }
    };
    let base = String::from_utf8_lossy(&base).trim().to_owned();
    // Outside Git's own diff, no program of the repository's configuration
    // runs: no external diff and no text conversion.
    let diff = [
        "-c",
        "core.quotePath=false",
        "--no-pager",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    out(&worktree::git(
        &top,
        diff.iter().copied().chain([base.as_str(), "--"]),
    )?);
    let untracked = worktree::git(&top, ["ls-files", "--others", "--exclude-standard", "-z"])?;
    for file in untracked
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
    {
        if stop.is_cancelled() {
            break;
        }
        let file = String::from_utf8_lossy(file);
        // An addition is a difference, which `--no-index` exits 1 for.
        let added = worktree::run(
            &top,
            diff.iter()
                .copied()
                .chain(["--no-index", "--", "/dev/null", file.as_ref()]),
        )?;
        out(&added.stdout);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
