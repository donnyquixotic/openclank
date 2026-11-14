//! A fixed-scope source attempt owns its native worker until the transaction has drained, including when its future is dropped.

use std::future::{Future, ready};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};

use oclank_core::permissions::source_load::{
    Current, GrantRequest, PolicySource, Request, SourceError, SourceFuture, StoreFuture,
};
use oclank_core::redact::Redactor;
use tokio::sync::oneshot;

use super::load;
use super::transaction::update::{self, Budget};
use crate::repository::Binding;

/// Only selected source paths are retained; every attempt recollects and validates.
pub(crate) struct Sources {
    data: Arc<PathBuf>,
    binding: Arc<Binding>,
    redactor: Arc<Redactor>,
}

impl Sources {
    /// Captures selected metadata without collecting sources or creating directories.
    pub(crate) fn new(data: PathBuf, binding: Binding, redactor: Arc<Redactor>) -> Self {
        Self {
            data: Arc::new(data),
            binding: Arc::new(binding),
            redactor,
        }
    }
}

impl PolicySource for Sources {
    fn attempt(&self, request: Request) -> SourceFuture {
        let data = Arc::clone(&self.data);
        let binding = Arc::clone(&self.binding);
        let redactor = Arc::clone(&self.redactor);
        spawn(move || {
            let context = load::Context {
                mode: request.current.mode,
                sandbox: &request.current.sandbox,
                current: Some(Current {
                    policy: &request.current,
                    max_mode: Some(request.max_mode),
                }),
                activity: request.activity,
            };
            load::attempt(
                &data,
                binding.sources().as_ref(),
                &context,
                &redactor,
                request.acknowledged.as_ref(),
                request.deferred.as_ref(),
            )
            .map_err(|error| SourceError::Load(error.to_string()))
        })
    }

    fn store(&self, request: GrantRequest) -> StoreFuture {
        let data = Arc::clone(&self.data);
        let binding = Arc::clone(&self.binding);
        let redactor = Arc::clone(&self.redactor);
        spawn(move || {
            let scope = binding.sources().ok_or_else(|| {
                SourceError::Load("rule storage requires a bound source scope".into())
            })?;
            let empty = oclank_core::permissions::SecretExclusions::default();
            let held = request.current.secret_exclusions.as_ref().unwrap_or(&empty);
            update::store_rule(
                &data,
                &scope,
                &request.rule,
                &redactor,
                &Budget {
                    mode: request.current.mode,
                    sandbox: &request.current.sandbox,
                    held_exclusions: held,
                },
            )
            .map_err(|error| SourceError::Load(error.to_string()))
        })
    }
}

/// Starts native work immediately; its returned future owns the worker until joined.
fn spawn<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, SourceError> + Send + 'static,
) -> Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send>> {
    let (sender, receiver) = oneshot::channel();
    match thread::Builder::new()
        .name("oclank-policy-sources".into())
        .spawn(move || {
            // Delivery never waits for a receiver, including an abandoned attempt.
            sender.send(work()).ok();
        }) {
        Ok(worker) => Box::pin(Working {
            receiver,
            worker: Some(worker),
        }),
        Err(error) => Box::pin(ready(Err(SourceError::Spawn(error)))),
    }
}

/// A receiver that keeps its worker owned through completion or abandonment.
struct Working<T> {
    receiver: oneshot::Receiver<Result<T, SourceError>>,
    worker: Option<JoinHandle<()>>,
}

impl<T> Future for Working<T> {
    type Output = Result<T, SourceError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Poll::Ready(result) = Pin::new(&mut self.receiver).poll(cx) else {
            return Poll::Pending;
        };
        let joined = self.worker.take().map(JoinHandle::join);
        Poll::Ready(match joined {
            Some(Ok(())) => result.unwrap_or(Err(SourceError::Lost)),
            Some(Err(_)) => Err(SourceError::Panicked),
            None => Err(SourceError::Lost),
        })
    }
}

impl<T> Drop for Working<T> {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            // There is no result recipient on this fallback path, but the
            // started filesystem transaction must finish before ownership ends.
            worker.join().ok();
        }
    }
}

#[cfg(test)]
mod tests;
