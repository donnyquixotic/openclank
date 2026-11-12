//! Undecided work waits for reloads; root end drains IO before a fresh safe-boundary completion.

use std::convert::Infallible;
use std::pin::pin;
use std::task::Poll;

use tokio_util::sync::CancellationToken;

use super::{Origin, Pending};
use crate::frontend::{EventKind, PermissionEvent};
use crate::permissions::source_load::Activity;
use crate::session::inbox::Woke;
use crate::session::{Session, SessionError};

impl Session {
    pub(in crate::session) fn reload_loading(&self) -> bool {
        self.reload
            .as_ref()
            .is_some_and(|reload| matches!(reload.pending, Some(Pending::Loading(_))))
    }

    pub(in crate::session) const fn set_source_activity(&mut self, activity: Activity) {
        if let Some(reload) = self.reload.as_mut() {
            reload.activity = activity;
        }
    }

    pub(in crate::session) async fn wait_reload(
        &mut self,
        cancel: &CancellationToken,
        questions: bool,
    ) -> Result<(), SessionError> {
        loop {
            let pending = self
                .reload
                .as_ref()
                .is_some_and(|reload| match reload.pending {
                    Some(Pending::Loading(_)) => true,
                    Some(Pending::Question { .. }) => questions && !cancel.is_cancelled(),
                    None => false,
                });
            if self
                .quit
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                self.cancel_reload();
                self.quitting = true;
            }
            if !pending || self.quitting {
                return Ok(());
            }
            let wake = if cancel.is_cancelled() {
                self.quit.clone().unwrap_or_default()
            } else {
                cancel.clone()
            };
            let cancelled = pin!(wake.cancelled());
            match self.woken(cancelled, |_| Poll::<Infallible>::Pending).await {
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel))?,
                Woke::Reload(complete) => self.complete_reload(*complete)?,
                Woke::Cancelled => {}
                Woke::Other(never) => match never {},
            }
        }
    }

    pub(in crate::session) async fn idle_source_boundary(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        if self
            .reload
            .as_ref()
            .is_some_and(|reload| reload.activity == Activity::Active)
        {
            self.source_boundary(false, cancel).await?;
        }
        Ok(())
    }

    pub(in crate::session) async fn source_boundary(
        &mut self,
        questions: bool,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some(mut reload) = self.reload.take() else {
            return Ok(());
        };
        let replay = self.fold()?;
        if replay.open_turn.is_some()
            || crate::session::ownership::pending(&replay).is_some()
            || self.grant_pending()
        {
            reload.activity = Activity::Active;
            self.reload = Some(reload);
            return Ok(());
        }
        reload.activity = Activity::SafeBoundary;
        if self.source_stopping() {
            self.reload = Some(reload);
            return Ok(());
        }
        let mut started = false;
        match reload.pending.take() {
            Some(Pending::Question {
                id,
                question,
                origin,
            }) => {
                if question.activity == Activity::SafeBoundary {
                    reload.pending = Some(Pending::Question {
                        id,
                        question,
                        origin,
                    });
                } else {
                    started = true;
                    reload.start(
                        self.source_version(Activity::SafeBoundary),
                        std::sync::Arc::clone(&self.live.policy),
                        None,
                        Origin::Boundary,
                    );
                }
            }
            pending => reload.pending = pending,
        }
        if reload.pending.is_none() && reload.deferred.is_some() {
            started = true;
            reload.start(
                self.source_version(Activity::SafeBoundary),
                std::sync::Arc::clone(&self.live.policy),
                None,
                Origin::Boundary,
            );
        }
        self.reload = Some(reload);
        if started {
            self.emit(EventKind::Permissions(PermissionEvent::Loading));
        }
        self.wait_reload(cancel, questions).await
    }
}
