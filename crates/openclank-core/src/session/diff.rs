//! `/diff`: your folder's changes since its last commit, shown to you and
//! never sent to the model. OpenClank reads them with its own Git calls
//! between turns, and Ctrl-C stops them.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::tools::{DEFAULT_TIMEOUT_S, Stop};
use crate::workspace::changes::{Compared, Content, MAX_SHOWN, Shown, Status};

/// What `/diff` says outside a Git repository.
const NO_REPOSITORY: &str =
    "This folder isn't in a Git repository, so /diff has nothing to compare with.";

impl Session {
    /// Shows the working tree's changes when `/diff` asked for them.
    pub(super) async fn show_diff_if_asked(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        if !std::mem::take(&mut self.diff_asked) || self.quitting {
            return Ok(());
        }
        let top = self
            .files
            .as_ref()
            .and_then(|files| files.workspace().git_root())
            .map(Path::to_owned);
        let Some(top) = top else {
            self.emit(EventKind::Diff(NO_REPOSITORY.to_owned()));
            return Ok(());
        };
        let cancel = quit.child_token();
        let stop = Stop::new(
            cancel.clone(),
            Instant::now() + Duration::from_secs(DEFAULT_TIMEOUT_S),
        );
        let read = self
            .on_worker(&cancel, move || changes(&top, &stop))
            .await?;
        let text = match read {
            Ok(text) if text.is_empty() => "No changes since the last commit.".to_owned(),
            Ok(text) => self.redactor.redact(&text).into_owned(),
            Err(error) => self.redactor.redact(&error.to_string()).into_owned(),
        };
        self.emit(EventKind::Diff(text));
        Ok(())
    }
}

/// Every change in the working tree whose top is `top`, as a diff.
fn changes(top: &Path, stop: &Stop) -> io::Result<String> {
    let compared = Compared::last_commit(top)?;
    let mut text = String::new();
    for change in compared.changes(stop)? {
        let shown = compared.shown(&change, stop)?;
        // Git's own diff names its file; anything else gets a line that does.
        if !matches!(&shown, Shown::Diff { text, .. } if text.starts_with("diff ")) {
            let status = match change.status {
                Status::Changed => "",
                Status::New => " (new)",
                Status::Deleted => " (deleted)",
            };
            text.extend(["diff ", &change.path, status, "\n"]);
        }
        text.push_str(&described(&shown, &change.content));
    }
    Ok(text)
}

/// What `shown` says of a change to a file holding `content`.
fn described(shown: &Shown, content: &Content) -> String {
    match (shown, content) {
        (Shown::Diff { text, cut: false }, _) => text.clone(),
        (Shown::Diff { text, cut: true }, _) => {
            format!("{text}(cut at {} MB)\n", MAX_SHOWN >> 20)
        }
        (Shown::Binary(Some(size)), _) => format!("Binary file, not shown, {size} bytes\n"),
        (Shown::Binary(None), _) => "Binary file, not shown\n".to_owned(),
        (Shown::Link(target), _) => format!("A link to {target}\n"),
        (Shown::Gone, _) => "Gone since it was listed\n".to_owned(),
        (Shown::Listed, _) => "A repository inside yours\n".to_owned(),
    }
}
