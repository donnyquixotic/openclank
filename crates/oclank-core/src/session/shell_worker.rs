//! The thread an approved command runs on. It reports the process it
//! started, and waits for the engine to record it before taking output, then
//! reports how the command ended.

use std::io;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use tokio::sync::mpsc as async_channel;
use tokio_util::sync::CancellationToken;

use crate::capture::CaptureContext;
use crate::record::ProcessIdentity;
use crate::tools::Stop;
use crate::tools::command::{CommandFailure, PreparedCommand, ReleasedCommand};

/// What the worker reports.
pub(super) enum Event {
    /// The process started; the sender takes whether its record was written.
    Started(ProcessIdentity, u32, mpsc::Sender<bool>),
    Finished(Result<Box<ReleasedCommand>, CommandFailure>),
}

/// One command's thread.
pub(super) struct Worker {
    events: async_channel::UnboundedReceiver<Event>,
    thread: JoinHandle<()>,
}

impl Worker {
    /// Runs `prepared` on its own thread until its timeout or `cancel`.
    pub(super) fn spawn(
        prepared: Box<dyn PreparedCommand>,
        context: CaptureContext,
        cancel: CancellationToken,
    ) -> io::Result<Self> {
        let (events_tx, events) = async_channel::unbounded_channel();
        let thread = thread::Builder::new()
            .name("oclank-command".into())
            .spawn(move || {
                let mut started = |identity, pgid| {
                    let (ack, accepted) = mpsc::channel();
                    events_tx.send(Event::Started(identity, pgid, ack)).is_ok()
                        && accepted.recv().unwrap_or(false)
                };
                let stop = Stop::new(cancel, Instant::now() + prepared.timeout());
                let result = prepared.run(&context, &stop, &mut started);
                events_tx.send(Event::Finished(result.map(Box::new))).ok();
            })?;
        Ok(Self { events, thread })
    }

    /// Receives the process's start and the command's end.
    pub(super) const fn events(&mut self) -> &mut async_channel::UnboundedReceiver<Event> {
        &mut self.events
    }

    /// Stops taking reports and waits for the thread to end.
    pub(super) fn finish(mut self) {
        self.events.close();
        while self.events.try_recv().is_ok() {}
        drop(self.events);
        self.thread.join().ok();
    }
}
