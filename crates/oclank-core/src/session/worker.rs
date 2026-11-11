//! The thread one admitted read runs on. It prepares the call and reports
//! whether it reaches an exclusion, then waits: only the engine's go, sent
//! after the operation's intent is durable, lets it read. The engine keeps
//! serving the front-end while it waits on either step, and joins the
//! thread before settling the operation.

use std::io;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use tokio::sync::oneshot;

use crate::permissions::SecretExclusions;
use crate::tools::{Prepared, ReadBackend, ReadCall, ReadFailure, Stop};

/// What a read produced: its bounded result, or why it has none.
pub(super) type ReadResult = Result<String, ReadFailure>;

/// A read's thread, from preparation until it is joined.
pub(super) struct Worker {
    /// Whether preparation found an exclusion.
    excluded: oneshot::Receiver<bool>,
    go: oneshot::Sender<()>,
    result: oneshot::Receiver<ReadResult>,
    thread: JoinHandle<()>,
}

impl Worker {
    /// Starts preparing `call` on `backend`, stopping as `stop` says.
    ///
    /// # Errors
    ///
    /// Returns the error of a thread the system could not start.
    pub(super) fn spawn(
        backend: Arc<dyn ReadBackend>,
        call: ReadCall,
        exclusions: SecretExclusions,
        stop: Stop,
    ) -> io::Result<Self> {
        let (excluded_tx, excluded) = oneshot::channel();
        let (go, go_rx) = oneshot::channel();
        let (result_tx, result) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("oclank-read".to_owned())
            .spawn(move || {
                let prepared = match backend.prepare(&call, &exclusions, &stop) {
                    Prepared::Excluded => {
                        // The engine denies the call; nothing is left to do.
                        excluded_tx.send(true).ok();
                        return;
                    }
                    Prepared::Ready(prepared) => prepared,
                };
                // A dropped receiver or go means the engine settled the call
                // without dispatching it, so the prepared read never runs.
                if excluded_tx.send(false).is_err() || go_rx.blocking_recv().is_err() {
                    return;
                }
                result_tx.send(prepared.run(&stop)).ok();
            })?;
        Ok(Self {
            excluded,
            go,
            result,
            thread,
        })
    }

    /// Receives whether preparation found an exclusion.
    pub(super) const fn excluded(&mut self) -> &mut oneshot::Receiver<bool> {
        &mut self.excluded
    }

    /// Lets the prepared read run, and returns where its result arrives.
    pub(super) fn dispatch(self) -> Dispatched {
        // A thread that already ended leaves the result channel closed,
        // which the engine reports as a lost worker.
        self.go.send(()).ok();
        Dispatched {
            result: self.result,
            thread: self.thread,
        }
    }

    /// Settles the call without running it, and waits for the thread.
    pub(super) fn abandon(self) {
        drop(self.go);
        join(self.thread);
    }
}

/// A read that was let run.
pub(super) struct Dispatched {
    result: oneshot::Receiver<ReadResult>,
    thread: JoinHandle<()>,
}

impl Dispatched {
    /// Receives the read's result.
    pub(super) const fn result(&mut self) -> &mut oneshot::Receiver<ReadResult> {
        &mut self.result
    }

    /// Waits for the thread, which has sent its result or ended without one.
    pub(super) fn join(self) {
        join(self.thread);
    }
}

/// Waits for a read's thread. A thread that panicked already closed its
/// channels, which the engine reports, so its payload adds nothing.
fn join(thread: JoinHandle<()>) {
    thread.join().ok();
}
