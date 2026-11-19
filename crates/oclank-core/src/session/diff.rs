//! `/diff`: the working tree's changes, shown to you and never sent to the
//! model. It runs Git between turns through the session's command backend,
//! as a `!command` would, and Ctrl-C stops it.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::record::Sandbox;
use crate::tools::{DEFAULT_TIMEOUT_S, OutputCollector, ShellCall, Stop};

/// From the repository's top: the changes against `HEAD`, or against the
/// empty tree before the first commit, then each untracked file that is not
/// ignored as an addition.
pub(super) const DIFF_SCRIPT: &str = r#"top=$(git rev-parse --show-toplevel) && cd "$top" && base=$(git rev-parse -q --verify HEAD || git hash-object -t tree /dev/null) && git -c core.quotePath=false --no-pager diff --no-color "$base" -- && git -c core.quotePath=false ls-files --others --exclude-standard | while IFS= read -r file; do git -c core.quotePath=false --no-pager diff --no-color --no-index -- /dev/null "$file"; done"#;

impl Session {
    /// Shows the working tree's changes when `/diff` asked for them.
    pub(super) async fn show_diff_if_asked(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        if !std::mem::take(&mut self.diff_asked) || self.quitting {
            return Ok(());
        }
        let Some(backend) = self.shell.as_ref().map(Arc::clone) else {
            self.emit(EventKind::Diff("Commands cannot run here.".to_owned()));
            return Ok(());
        };
        let call = ShellCall::new(DIFF_SCRIPT.to_owned(), DEFAULT_TIMEOUT_S);
        let cancel = quit.child_token();
        let stop = Stop::new(cancel.clone(), Instant::now() + call.timeout());
        let redactor = Arc::clone(&self.redactor);
        let (ended, output) = self
            .on_worker(&cancel, move || {
                let mut output = OutputCollector::new(&redactor);
                let ended = backend.run(&call, Sandbox::Outside, &stop, &mut |bytes| {
                    output.push(bytes);
                });
                (ended, output.finish())
            })
            .await?;
        let text = match ended {
            Err(error) => error.to_string(),
            Ok(_) if output.shown.is_empty() => "No changes.".to_owned(),
            Ok(_) => output.shown,
        };
        self.emit(EventKind::Diff(text));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
