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
    /// Prepares a read against current restrictions, or returns none when cancelled.
    pub(super) async fn prepare_read(
        &mut self,
        backend: Arc<dyn ReadBackend>,
        call: ReadCall,
        stop: Stop,
        cancel: &CancellationToken,
    ) -> Result<Option<(Worker, bool)>, SessionError> {
        loop {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            let revision = (self.live.seq, self.max_mode);
            let mut worker = Worker::spawn(
                Arc::clone(&backend),
                call.clone(),
                self.read_exclusions(),
                stop.clone(),
            )
            .map_err(SessionError::ToolThread)?;
            let prepared = async {
                let excluded = self.wait_for(cancel, worker.excluded()).await?;
                self.drain_inbox(Some(cancel))?;
                self.wait_reload(cancel, true).await?;
                Ok(excluded)
            }
            .await;
            match prepared {
                Err(error) => {
                    worker.abandon();
                    return Err(error);
                }
                Ok(excluded)
                    if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) =>
                {
                    return Ok(Some((worker, excluded)));
                }
                Ok(_) => {
                    worker.abandon();
                    self.drain_inbox(Some(cancel))?;
                }
            }
        }
    }

    /// Refreshes provisional edits before a decision, or returns none when cancelled.
    pub(super) async fn prepare_write(
        &mut self,
        backend: Arc<dyn WriteBackend>,
        call: WriteCall,
        stop: Stop,
        cancel: &CancellationToken,
    ) -> Result<Option<(WriteWorker, Prepared)>, SessionError> {
        loop {
            if cancel.is_cancelled() {
                return Ok(None);
            }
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
            let prepared = async {
                let prepared = self.wait_for(cancel, worker.prepared()).await?;
                self.drain_inbox(Some(cancel))?;
                self.wait_reload(cancel, true).await?;
                Ok(prepared)
            }
            .await;
            match prepared {
                Err(error) => {
                    worker.finish();
                    return Err(error);
                }
                Ok(prepared)
                    if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) =>
                {
                    return Ok(Some((worker, prepared)));
                }
                Ok(_) => {
                    worker.finish();
                    self.drain_inbox(Some(cancel))?;
                }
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
            self.wait_reload(cancel, true).await?;
            if cancel.is_cancelled() || revision == (self.live.seq, self.max_mode) {
                return Ok(loaded);
            }
        }
    }
}
