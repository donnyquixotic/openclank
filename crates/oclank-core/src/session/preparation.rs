//! Preparation is provisional until the inbox has been drained against the
//! same live policy and cap. Retrying joins the discarded worker and retains
//! the original deadline; decided operations keep their prepared target.

use std::sync::Arc;
use std::thread;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::worker::Worker;
use super::write_worker::{Prepared, WriteWorker};
use super::{Session, SessionError};
use crate::permissions::FileRestrictions;
use crate::tools::{ReadBackend, ReadCall, ReadFailure, Stop, WriteBackend, WriteCall};

impl Session {
    /// Prepares a read against the restrictions current at its first decision.
    pub(super) async fn prepare_read(
        &mut self,
        backend: Arc<dyn ReadBackend>,
        call: ReadCall,
        stop: Stop,
        cancel: &CancellationToken,
    ) -> Result<(Worker, bool), SessionError> {
        loop {
            let revision = (self.live.seq, self.max_mode);
            let mut worker = Worker::spawn(
                Arc::clone(&backend),
                call.clone(),
                self.read_exclusions(),
                stop.clone(),
            )
            .map_err(SessionError::ToolThread)?;
            let prepared = self.wait_for(cancel, worker.excluded()).await;
            let prepared = prepared.and_then(|excluded| {
                self.drain_inbox(Some(cancel))?;
                Ok(excluded)
            });
            match prepared {
                Err(error) => {
                    worker.abandon();
                    return Err(error);
                }
                Ok(excluded)
                    if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) =>
                {
                    return Ok((worker, excluded));
                }
                Ok(_) => worker.abandon(),
            }
        }
    }

    /// Refreshes provisional edits before any decision or approval can bind them.
    pub(super) async fn prepare_write(
        &mut self,
        backend: Arc<dyn WriteBackend>,
        call: WriteCall,
        stop: Stop,
        cancel: &CancellationToken,
    ) -> Result<(WriteWorker, Prepared), SessionError> {
        loop {
            let revision = (self.live.seq, self.max_mode);
            let restrictions =
                FileRestrictions::new(Arc::clone(&self.live.policy), Arc::clone(&self.redactor));
            let mut worker = WriteWorker::spawn(
                Arc::clone(&backend),
                call.clone(),
                restrictions,
                stop.clone(),
            )
            .map_err(SessionError::ToolThread)?;
            let prepared = self.wait_for(cancel, worker.prepared()).await;
            let prepared = prepared.and_then(|prepared| {
                self.drain_inbox(Some(cancel))?;
                Ok(prepared)
            });
            match prepared {
                Err(error) => {
                    worker.finish();
                    return Err(error);
                }
                Ok(prepared)
                    if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) =>
                {
                    return Ok((worker, prepared));
                }
                Ok(_) => worker.finish(),
            }
        }
    }

    /// Discards guidance, including failures, collected under superseded restrictions.
    pub(super) async fn prepare_guidance(
        &mut self,
        backend: Arc<dyn ReadBackend>,
        stop: Stop,
        cancel: &CancellationToken,
    ) -> Result<Result<String, ReadFailure>, SessionError> {
        loop {
            let revision = (self.live.seq, self.max_mode);
            let (sender, mut receiver) = oneshot::channel();
            let exclusions = self
                .live
                .policy
                .secret_exclusions
                .clone()
                .unwrap_or_default();
            let reads = Arc::clone(&backend);
            let attempt_stop = stop.clone();
            let thread = thread::Builder::new()
                .name("oclank-guidance".to_owned())
                .spawn(move || {
                    sender
                        .send(reads.turn_guidance(&exclusions, &attempt_stop))
                        .ok();
                })
                .map_err(SessionError::ToolThread)?;
            let loaded = self.wait_for(cancel, &mut receiver).await;
            thread.join().ok();
            let loaded = loaded?;
            self.drain_inbox(Some(cancel))?;
            if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) {
                return Ok(loaded);
            }
        }
    }
}
