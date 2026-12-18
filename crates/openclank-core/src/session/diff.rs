//! `/diff` and `v` in `/tasks`: the changes of your folder since its last
//! commit, or of a writer's checkout since the commit it started from,
//! shown to you and never sent to the model. They are read on a thread of
//! their own, so they open during a turn and an approval can be answered
//! over them; a new read or `StopReading` stops the one before.

use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::Session;
use crate::frontend::{ChangesRead, Event, EventKind};
use crate::record::SessionId;
use crate::redact::Redactor;
use crate::tools::{DEFAULT_TIMEOUT_S, Stop};
use crate::workspace::changes::{Change, Compared, Shown};
use crate::workspace::worktree::Worktree;

/// What `/diff` says outside a Git repository.
const NO_REPOSITORY: &str =
    "This folder isn't in a Git repository, so /diff has nothing to compare with.";

impl Session {
    /// Starts reading the changes `ReadChanges` asked for: of the writer
    /// `checkout`'s checkout, or of your folder, the list or `file`'s.
    pub(super) fn read_changes(&mut self, checkout: Option<SessionId>, file: Option<Change>) {
        self.stop_reading();
        let compared = match checkout {
            Some(child) => match self.ended_checkout(child) {
                Some((_, checkout)) => Ok(Some(Compared::checkout(&Worktree::at(
                    Path::new(&checkout.path),
                    &checkout.branch,
                    &checkout.base,
                )))),
                None => Err("That agent has no checkout to show."),
            },
            None => Ok(None),
        };
        let folder = self
            .files
            .as_ref()
            .map(|files| files.workspace().root().to_owned());
        let cancel = CancellationToken::new();
        self.reading = Some(cancel.clone());
        // Held weakly, so the session's end drops the sink and a read
        // still running keeps nothing waiting.
        let events = Arc::downgrade(&self.events);
        let redactor = Arc::clone(&self.redactor);
        let session = self.writer.session();
        thread::spawn(move || {
            let stop = Stop::new(
                cancel.clone(),
                Instant::now() + Duration::from_secs(DEFAULT_TIMEOUT_S),
            );
            let read = match compared {
                Err(why) => ChangesRead::Failed(why.to_owned()),
                Ok(Some(compared)) => read(&compared, file.as_ref(), &stop),
                Ok(None) => match folder.map(|folder| Compared::last_commit(&folder)) {
                    Some(Ok(Some(compared))) => read(&compared, file.as_ref(), &stop),
                    Some(Err(error)) => ChangesRead::Failed(error.to_string()),
                    Some(Ok(None)) | None => ChangesRead::Failed(NO_REPOSITORY.to_owned()),
                },
            };
            // A read stopped, or replaced, says nothing.
            if let Some(events) = events.upgrade()
                && !cancel.is_cancelled()
            {
                let kind = EventKind::Changes(redacted(read, &redactor));
                let mut sink = events.lock().unwrap_or_else(PoisonError::into_inner);
                sink(Event { session, kind });
            }
        });
    }

    /// Stops the read of changes still running, if any.
    pub(super) fn stop_reading(&mut self) {
        if let Some(reading) = self.reading.take() {
            reading.cancel();
        }
    }
}

/// The list of `compared`'s changes, or `file`'s change.
fn read(compared: &Compared, file: Option<&Change>, stop: &Stop) -> ChangesRead {
    let read = match file {
        None => compared.changes(stop).map(ChangesRead::Listed),
        Some(file) => compared.shown(file, stop).map(|shown| ChangesRead::Shown {
            file: file.clone(),
            shown,
        }),
    };
    read.unwrap_or_else(|error| ChangesRead::Failed(error.to_string()))
}

/// `read` with configured keys redacted from what it shows; file names stay
/// as they are, to read them by, and the interface draws them redacted.
fn redacted(read: ChangesRead, redactor: &Redactor) -> ChangesRead {
    let hide = |text: String| redactor.redact(&text).into_owned();
    match read {
        ChangesRead::Shown { file, shown } => {
            let shown = match shown {
                Shown::Diff { text, cut } => Shown::Diff {
                    text: hide(text),
                    cut,
                },
                Shown::Link(target) => Shown::Link(hide(target)),
                shown => shown,
            };
            ChangesRead::Shown { file, shown }
        }
        ChangesRead::Failed(why) => ChangesRead::Failed(hide(why)),
        read @ ChangesRead::Listed(_) => read,
    }
}
