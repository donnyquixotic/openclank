//! Waiting on the front-end while something else runs. Every wait the
//! session makes, between turns, during a retry's backoff and while a
//! response streams, puts a cancellation first, then the next command, then
//! what it is waiting for, so a cancel is never kept waiting behind a busy
//! stream or a flood of input.

use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio_util::sync::WaitForCancellationFuture;

use super::Session;
use crate::frontend::Command;

/// A command from the front-end, or the end of its channel.
#[derive(Debug)]
pub(super) enum Inbound {
    Command(Command),
    /// The front-end dropped its sender; nothing more will come.
    Closed,
}

/// What ended a wait.
pub(super) enum Woke<T> {
    Cancelled,
    Reload(Box<super::reload::Completion>),
    Inbound(Inbound),
    /// What the wait was for.
    Other(T),
}

impl Session {
    /// Waits until `cancelled` completes, a command arrives, or `other` is
    /// ready, taking them in that order when more than one is. Once the
    /// channel closes the session forgets it, so no later wait reads it.
    pub(super) async fn woken<T>(
        &mut self,
        mut cancelled: Pin<&mut WaitForCancellationFuture<'_>>,
        other: impl FnMut(&mut Context<'_>) -> Poll<T>,
    ) -> Woke<T> {
        self.woken_by(|cx| cancelled.as_mut().poll(cx).is_ready(), other)
            .await
    }

    /// Waits until a command arrives or `other` is ready, commands first,
    /// for work that observes cancellation itself and must be waited out:
    /// a cancel does not end this wait.
    pub(super) async fn inbound_or<T>(
        &mut self,
        other: impl FnMut(&mut Context<'_>) -> Poll<T>,
    ) -> Woke<T> {
        self.woken_by(|_| false, other).await
    }

    async fn woken_by<T>(
        &mut self,
        mut cancelled: impl FnMut(&mut Context<'_>) -> bool,
        mut other: impl FnMut(&mut Context<'_>) -> Poll<T>,
    ) -> Woke<T> {
        let woke = poll_fn(|cx| {
            if cancelled(cx) {
                return Poll::Ready(Woke::Cancelled);
            }
            if let Some(inbox) = self.inbox.as_mut()
                && let Poll::Ready(command) = inbox.poll_recv(cx)
            {
                return Poll::Ready(Woke::Inbound(
                    command.map_or(Inbound::Closed, Inbound::Command),
                ));
            }
            if let Some(reload) = self.reload.as_mut()
                && let Poll::Ready(complete) = reload.poll(cx)
            {
                return Poll::Ready(Woke::Reload(Box::new(complete)));
            }
            other(cx).map(Woke::Other)
        })
        .await;
        if matches!(woke, Woke::Inbound(Inbound::Closed)) {
            self.inbox = None;
        }
        woke
    }
}
