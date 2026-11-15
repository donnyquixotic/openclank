//! Command preparation remains provisional; a synchronous spawn handshake seals the launch transition.

use std::io;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use tokio::sync::{mpsc as async_channel, oneshot};

use super::shell_prepared::{PreparationFailure, PreparedShell};
use crate::capture::CaptureContext;
use crate::record::ProcessIdentity;
use crate::tools::Stop;
use crate::tools::command::{CommandBackend, CommandFailure, PreparedCommand, ReleasedCommand};
use crate::tools::shell::request::ShellInput;

/// Identity acceptance blocks report pumping; a terminal event carries only a released account.
pub(super) enum Event {
    Started(ProcessIdentity, u32, mpsc::Sender<bool>),
    Finished(Result<Box<ReleasedCommand>, CommandFailure>),
}

/// One preparation thread, retained through native cleanup or ordinary release.
pub(super) struct Worker {
    prepared: oneshot::Receiver<Result<PreparedShell, PreparationFailure>>,
    go: mpsc::Sender<Box<dyn PreparedCommand>>,
    spawned: mpsc::Receiver<()>,
    events: async_channel::UnboundedReceiver<Event>,
    thread: JoinHandle<()>,
}

impl Worker {
    /// Bounds metadata preparation while the engine serves input and source loads.
    /// Execution gets its own deadline only after the approved start arrives.
    pub(super) fn spawn(
        backend: Arc<dyn CommandBackend>,
        call: ShellInput,
        snapshot: Arc<crate::record::Policy>,
        redactor: Arc<crate::redact::Redactor>,
        context: CaptureContext,
        stop: Stop,
    ) -> io::Result<Self> {
        let (prepared_tx, prepared) = oneshot::channel();
        let (go, go_rx) = mpsc::channel::<Box<dyn PreparedCommand>>();
        let (spawned_tx, spawned) = mpsc::channel();
        let (events_tx, events) = async_channel::unbounded_channel();
        let thread = thread::Builder::new()
            .name("oclank-command".into())
            .spawn(move || {
                if prepared_tx
                    .send(PreparedShell::prepare(
                        call, snapshot, &redactor, &*backend, &stop,
                    ))
                    .is_err()
                {
                    return;
                }
                let Ok(prepared) = go_rx.recv() else {
                    return;
                };
                let mut spawned = || {
                    spawned_tx.send(()).ok();
                };
                let mut started = |identity, pgid| {
                    let (ack, accepted) = mpsc::channel();
                    events_tx.send(Event::Started(identity, pgid, ack)).is_ok()
                        && accepted.recv().unwrap_or(false)
                };
                let execution =
                    Stop::new(stop.cancel().clone(), Instant::now() + prepared.timeout());
                let result = prepared.run(&context, &execution, &mut spawned, &mut started);
                // Pre-spawn refusal and worker disconnect both end the engine's synchronous wait.
                drop(spawned_tx);
                events_tx.send(Event::Finished(result.map(Box::new))).ok();
            })?;
        Ok(Self {
            prepared,
            go,
            spawned,
            events,
            thread,
        })
    }

    /// Receives the invocation or a failure before native execution.
    pub(super) const fn prepared(
        &mut self,
    ) -> &mut oneshot::Receiver<Result<PreparedShell, PreparationFailure>> {
        &mut self.prepared
    }

    /// Blocks without polling policy publication until actual spawn or pre-spawn completion.
    /// A disconnected worker leaves the synced intent open for recovery.
    pub(super) fn start(&self, prepared: Box<dyn PreparedCommand>) -> Result<(), ()> {
        self.go.send(prepared).map_err(|_| ())?;
        // Disconnect is not release: the terminal event or closed event channel decides failure.
        self.spawned.recv().ok();
        Ok(())
    }

    /// Receives identity acceptance requests and the terminal execution result.
    pub(super) const fn events(&mut self) -> &mut async_channel::UnboundedReceiver<Event> {
        &mut self.events
    }

    /// Ends provisional work, or abandons report acceptance and waits for bounded native cleanup.
    pub(super) fn finish(mut self) {
        self.events.close();
        while self.events.try_recv().is_ok() {}
        drop(self.go);
        drop(self.events);
        self.thread.join().ok();
    }
}
