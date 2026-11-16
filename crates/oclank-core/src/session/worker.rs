//! The thread a file tool runs on, so the engine keeps serving the front-end
//! while it waits. The tool checks its stop, which observes the turn's
//! cancellation, so a cancelled call returns promptly.

use std::io;
use std::thread::{self, JoinHandle};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};

/// One call's thread, until it is joined.
struct Worker<T> {
    result: oneshot::Receiver<T>,
    thread: JoinHandle<()>,
}

impl<T: Send + 'static> Worker<T> {
    fn spawn(work: impl FnOnce() -> T + Send + 'static) -> io::Result<Self> {
        let (sender, result) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("oclank-files".to_owned())
            .spawn(move || {
                // A dropped receiver means the session stopped waiting.
                sender.send(work()).ok();
            })?;
        Ok(Self { result, thread })
    }
}

impl Session {
    /// Runs `work` on its own thread and waits for its result while serving
    /// the front-end.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ToolThread`] when no thread could start, and
    /// [`SessionError::ToolWorker`] when the thread ended without a result.
    pub(super) async fn on_worker<T: Send + 'static>(
        &mut self,
        cancel: &CancellationToken,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, SessionError> {
        let mut worker = Worker::spawn(work).map_err(SessionError::ToolThread)?;
        let result = self.wait_for(cancel, &mut worker.result).await;
        // A thread that panicked already closed its channel, which the wait
        // reported, so its payload adds nothing.
        worker.thread.join().ok();
        result
    }
}
