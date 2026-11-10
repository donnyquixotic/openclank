//! The thread one admitted edit or write runs on. It prepares the call and
//! reports what it found, then takes each further step only when the engine
//! asks: the worktree lock, the revalidation under it and, once the intent is
//! durable, the install. The engine serves the front-end while it waits on
//! any step. Dropping the worker's steps ends the thread, which releases the
//! lock it holds.

use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use tokio::sync::oneshot;

use crate::permissions::{FileRestrictions, Spelling};
use crate::record::PolicyDenial;
use crate::tools::{
    Change, InstallFailure, LockFailure, Preparation, PreparedWrite, Stop, WriteBackend, WriteCall,
    WriteFailure,
};

/// What preparation found, as the engine sees it: the spellings it
/// classified and, for a computed change, a copy of what it would do.
pub(super) struct Prepared {
    pub(super) spellings: Vec<Spelling>,
    pub(super) found: Found,
}

/// How preparation ended.
pub(super) enum Found {
    Denied(PolicyDenial),
    Failed(WriteFailure),
    Ready(Change),
}

/// A step the engine asks of the worker, with where its result goes.
enum Step {
    Lock(Stop, oneshot::Sender<Result<(), LockFailure>>),
    Revalidate(oneshot::Sender<Result<Option<Vec<u8>>, WriteFailure>>),
    Install(oneshot::Sender<Result<String, InstallFailure>>),
}

/// An edit's thread, from preparation until it is joined.
pub(super) struct WriteWorker {
    prepared: oneshot::Receiver<Prepared>,
    steps: mpsc::Sender<Step>,
    thread: JoinHandle<()>,
}

impl WriteWorker {
    /// Starts preparing `call` on `backend` under `restrictions`, stopping
    /// as `stop` says.
    ///
    /// # Errors
    ///
    /// Returns the error of a thread the system could not start.
    pub(super) fn spawn(
        backend: Arc<dyn WriteBackend>,
        call: WriteCall,
        restrictions: FileRestrictions,
        stop: Stop,
    ) -> io::Result<Self> {
        let (prepared_tx, prepared) = oneshot::channel();
        let (steps, steps_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("oclank-edit".to_owned())
            .spawn(move || {
                run(
                    &*backend,
                    &call,
                    &restrictions,
                    &stop,
                    prepared_tx,
                    &steps_rx,
                );
            })?;
        Ok(Self {
            prepared,
            steps,
            thread,
        })
    }

    /// Receives what preparation found.
    pub(super) const fn prepared(&mut self) -> &mut oneshot::Receiver<Prepared> {
        &mut self.prepared
    }

    /// Asks the worker to take the worktree lock within `stop`.
    pub(super) fn lock(&self, stop: Stop) -> oneshot::Receiver<Result<(), LockFailure>> {
        self.ask(|reply| Step::Lock(stop, reply))
    }

    /// Asks the worker, holding the lock, to revalidate the change, which
    /// returns the existing target's bytes.
    pub(super) fn revalidate(&self) -> oneshot::Receiver<Result<Option<Vec<u8>>, WriteFailure>> {
        self.ask(Step::Revalidate)
    }

    /// Asks the worker to install the change; only after its intent is
    /// durable.
    pub(super) fn install(&self) -> oneshot::Receiver<Result<String, InstallFailure>> {
        self.ask(Step::Install)
    }

    fn ask<T>(&self, step: impl FnOnce(oneshot::Sender<T>) -> Step) -> oneshot::Receiver<T> {
        let (reply, receiver) = oneshot::channel();
        // A thread that already ended leaves the reply closed, which the
        // engine reports as a lost worker.
        self.steps.send(step(reply)).ok();
        receiver
    }

    /// Ends the thread, releasing any lock it holds, and waits for it; a
    /// change not yet installed never is.
    pub(super) fn finish(self) {
        drop(self.steps);
        // A thread that panicked already closed its channels, which the
        // engine reports, so its payload adds nothing.
        self.thread.join().ok();
    }
}

/// The worker's whole life: each step runs only when the engine asks for
/// it, and a closed channel or an unexpected step ends it, which drops the
/// lock and the change not installed.
fn run(
    backend: &dyn WriteBackend,
    call: &WriteCall,
    restrictions: &FileRestrictions,
    stop: &Stop,
    prepared: oneshot::Sender<Prepared>,
    steps: &mpsc::Receiver<Step>,
) {
    let PreparedWrite {
        spellings,
        preparation,
    } = backend.prepare(call, restrictions, stop);
    let (found, change) = match preparation {
        Preparation::Denied(denial) => (Found::Denied(denial), None),
        Preparation::Failed(failure) => (Found::Failed(failure), None),
        Preparation::Ready(change) => (Found::Ready(change.change().clone()), Some(change)),
    };
    if prepared.send(Prepared { spellings, found }).is_err() {
        return;
    }
    let Some(mut change) = change else {
        return;
    };
    let Ok(Step::Lock(stop, reply)) = steps.recv() else {
        return;
    };
    let lock = match backend.lock(&stop) {
        Ok(lock) => lock,
        Err(failure) => {
            reply.send(Err(failure)).ok();
            return;
        }
    };
    if reply.send(Ok(())).is_err() {
        return;
    }
    let Ok(Step::Revalidate(reply)) = steps.recv() else {
        return;
    };
    let revalidated = change.revalidate(&stop);
    let valid = revalidated.is_ok();
    if reply.send(revalidated).is_err() || !valid {
        return;
    }
    let Ok(Step::Install(reply)) = steps.recv() else {
        return;
    };
    let installed = change.install(&stop);
    // Released once every new entry is durable, before the engine records
    // the outcome, so another session never waits on this one's writer.
    drop(lock);
    reply.send(installed).ok();
}
