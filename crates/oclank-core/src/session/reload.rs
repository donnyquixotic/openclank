//! One owned source attempt is serialized with root publication. Comparison-only questions release all native work; cancellation drains started transactions while preserving durable authority.

use std::sync::Arc;
use std::task::{Context, Poll};

use super::commands::{Ending, Refusal};
use super::{Session, SessionError};
use crate::frontend::{EventKind, PermissionEvent, PermissionPromptId};
use crate::permissions::source_load::{
    Activity, Attempt, Deferred, PolicySource, Question, Request, SourceError, SourceFuture,
    question_display, screened_notice,
};
use crate::record::{PermissionMode, Policy, Seq};

mod boundary;
mod publication;

/// Owned before the session writer, so fallback future drop drains before unlock.
pub(super) struct Reload {
    pub(in crate::session) source: Arc<dyn PolicySource>,
    pending: Option<Pending>,
    deferred: Option<Deferred>,
    activity: Activity,
    next_question: u64,
    pub(in crate::session) transaction: Option<super::grant::transaction::Pending>,
}

enum Pending {
    Loading(Box<Loading>),
    Question {
        id: PermissionPromptId,
        question: Box<Question>,
        origin: Origin,
    },
}

struct Loading {
    future: SourceFuture,
    version: Version,
    accepted: Option<Question>,
    origin: Origin,
    disposition: Disposition,
}

#[derive(Clone, Copy)]
enum Origin {
    User,
    Boundary,
    Grant(Seq),
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum Disposition {
    Apply,
    Repeat,
    Cancel,
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct Version {
    policy: Seq,
    max_mode: PermissionMode,
    activity: Activity,
}

/// A joined result, ready for the root's synchronous publication boundary.
pub(super) struct Completion {
    result: Result<Attempt, SourceError>,
    version: Version,
    accepted: Option<Question>,
    origin: Origin,
    disposition: Disposition,
}

impl Reload {
    pub(super) fn new(source: Arc<dyn PolicySource>) -> Self {
        Self {
            source,
            pending: None,
            deferred: None,
            activity: Activity::SafeBoundary,
            next_question: 0,
            transaction: None,
        }
    }

    fn start(
        &mut self,
        version: Version,
        current: Arc<Policy>,
        accepted: Option<Question>,
        origin: Origin,
    ) {
        let future = self.source.attempt(Request {
            current,
            max_mode: version.max_mode,
            activity: version.activity,
            acknowledged: accepted.clone(),
            deferred: self.deferred.clone(),
        });
        self.pending = Some(Pending::Loading(Box::new(Loading {
            future,
            version,
            accepted,
            origin,
            disposition: Disposition::Apply,
        })));
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Completion> {
        match self.pending.take() {
            Some(Pending::Loading(mut loading)) => match loading.future.as_mut().poll(cx) {
                Poll::Ready(result) => Poll::Ready(Completion {
                    result,
                    version: loading.version,
                    accepted: loading.accepted,
                    origin: loading.origin,
                    disposition: loading.disposition,
                }),
                Poll::Pending => {
                    self.pending = Some(Pending::Loading(loading));
                    Poll::Pending
                }
            },
            pending => {
                self.pending = pending;
                Poll::Pending
            }
        }
    }
}

impl Session {
    /// Source dispatch observes the session quit signal, independently of turn cancellation.
    fn source_stopping(&mut self) -> bool {
        self.quitting |= self
            .quit
            .as_ref()
            .is_some_and(tokio_util::sync::CancellationToken::is_cancelled);
        self.quitting
    }

    const fn source_version(&self, activity: Activity) -> Version {
        Version {
            policy: self.live.seq,
            max_mode: self.max_mode,
            activity,
        }
    }

    pub(super) fn reload_permissions(&mut self) -> Result<(), SessionError> {
        if self.source_stopping() {
            self.cancel_reload();
            return Ok(());
        }
        let Some(mut reload) = self.reload.take() else {
            self.permission_stopped("Permission source reload is unavailable.");
            return self.refuse(
                Refusal::Unsupported,
                "permission source reload is unavailable",
            );
        };
        if reload.transaction.is_some() {
            self.reload = Some(reload);
            return self.refuse(
                Refusal::Unsupported,
                "an always rule transaction is in progress",
            );
        }
        if let Some(Pending::Loading(loading)) = reload.pending.as_mut() {
            loading.disposition = Disposition::Repeat;
        } else {
            reload.start(
                self.source_version(reload.activity),
                Arc::clone(&self.live.policy),
                None,
                Origin::User,
            );
        }
        self.reload = Some(reload);
        self.emit(EventKind::Permissions(PermissionEvent::Loading));
        Ok(())
    }

    pub(super) fn answer_permissions(
        &mut self,
        id: PermissionPromptId,
        accepted: bool,
    ) -> Result<(), SessionError> {
        if self.source_stopping() {
            self.cancel_reload();
            return Ok(());
        }
        let Some(mut reload) = self.reload.take() else {
            return self.refuse(Refusal::Answer, "no permission comparison is waiting");
        };
        match reload.pending.take() {
            Some(Pending::Question {
                id: expected,
                question,
                origin,
            }) if id == expected => {
                if accepted {
                    reload.start(
                        self.source_version(reload.activity),
                        Arc::clone(&self.live.policy),
                        Some(*question),
                        origin,
                    );
                    self.emit(EventKind::Permissions(PermissionEvent::Loading));
                } else {
                    reload.deferred = None;
                    if let Some(transaction) = &mut reload.transaction {
                        transaction.fail("permission changes were declined");
                    }
                    self.permission_stopped(
                        "Permission changes declined; current permissions retained.",
                    );
                }
                self.reload = Some(reload);
                Ok(())
            }
            pending => {
                reload.pending = pending;
                self.reload = Some(reload);
                self.refuse(
                    Refusal::Answer,
                    "that permission comparison is no longer waiting",
                )
            }
        }
    }

    pub(super) fn cancel_reload(&mut self) {
        let Some(reload) = self.reload.as_mut() else {
            return;
        };
        match reload.pending.as_mut() {
            Some(Pending::Loading(loading)) => {
                if matches!(loading.origin, Origin::Grant(_)) {
                    return;
                }
                if loading.disposition == Disposition::Cancel {
                    return;
                }
                loading.disposition = Disposition::Cancel;
                if matches!(loading.origin, Origin::Boundary) {
                    reload.deferred = None;
                }
            }
            Some(Pending::Question { .. }) => {
                reload.pending = None;
                reload.deferred = None;
            }
            None => return,
        }
        self.permission_stopped("Permission reload cancelled; current permissions retained.");
    }

    fn permission_stopped(&mut self, message: &str) {
        self.emit(EventKind::Permissions(PermissionEvent::Stopped {
            message: screened_notice(message, &self.redactor),
        }));
    }

    pub(super) fn complete_reload(&mut self, completion: Completion) -> Result<(), SessionError> {
        let Some(mut reload) = self.reload.take() else {
            return Ok(());
        };
        if self.source_stopping() {
            reload.pending = None;
            reload.deferred = None;
            self.reload = Some(reload);
            return Ok(());
        }
        let version = self.source_version(reload.activity);
        match completion.disposition {
            Disposition::Cancel => {
                self.reload = Some(reload);
                return Ok(());
            }
            Disposition::Repeat => {
                reload.start(version, Arc::clone(&self.live.policy), None, Origin::User);
                self.reload = Some(reload);
                return Ok(());
            }
            Disposition::Apply => {}
        }
        match completion.result {
            Err(error) => {
                reload.deferred = None;
                if let Some(transaction) = &mut reload.transaction {
                    transaction.fail(&error.to_string());
                }
                self.permission_stopped(&error.to_string());
            }
            Ok(Attempt::Restart) => reload.start(
                version,
                Arc::clone(&self.live.policy),
                None,
                completion.origin,
            ),
            Ok(_) if version != completion.version => {
                reload.start(
                    version,
                    Arc::clone(&self.live.policy),
                    completion.accepted,
                    completion.origin,
                );
            }
            Ok(Attempt::Question(question)) => {
                if reload
                    .deferred
                    .as_ref()
                    .is_some_and(|deferred| !deferred.matches(&question.current))
                {
                    reload.deferred = None;
                }
                let display = question_display(&question, &self.redactor)?;
                if self.ending == Ending::Exec || self.inbox.is_none() {
                    if let Some(transaction) = &mut reload.transaction {
                        transaction.fail("permission relaxation needs an interactive answer");
                        self.reload = Some(reload);
                        return Ok(());
                    }
                    return Err(SessionError::PermissionAcknowledgement(display));
                }
                reload.next_question = reload
                    .next_question
                    .checked_add(1)
                    .ok_or(SessionError::PermissionPromptsExhausted)?;
                let id = PermissionPromptId(reload.next_question);
                reload.pending = Some(Pending::Question {
                    id,
                    question: Box::new(question),
                    origin: completion.origin,
                });
                self.emit(EventKind::Permissions(PermissionEvent::Question {
                    id,
                    display,
                }));
            }
            Ok(Attempt::Ready(ready)) => {
                self.apply_source_ready(&mut reload, ready, completion.origin)?;
            }
        }
        self.reload = Some(reload);
        Ok(())
    }
}
