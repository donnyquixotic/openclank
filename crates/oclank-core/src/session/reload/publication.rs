//! Whole source results publish normally or close one durable always transaction without reselecting authority.

use super::{Origin, Pending, Reload};
use crate::frontend::{EventKind, PermissionEvent};
use crate::permissions::source_load::{SourceError, diagnostic_display, same_policy_settings};
use crate::permissions::{
    CommandRules,
    source_load::{Loaded, Ready},
};
use crate::record::{ConfigSource, RecordBody, RuleRef, SessionSeq, Stored};
use crate::record::{Policy, Seq};
use crate::session::grant::transaction::{Closed, Phase};
use crate::session::{Session, SessionError};
use std::sync::Arc;

impl Session {
    /// Drains native work and expires comparisons before the transaction relinquishes ownership.
    pub(in crate::session) fn finish_grant_reload(
        &mut self,
    ) -> Option<crate::session::grant::transaction::Pending> {
        let mut reload = self.reload.take()?;
        let transaction = reload.transaction.take();
        if transaction.is_some() {
            self.expire_source_comparison(&mut reload);
            reload.pending = None;
        }
        self.reload = Some(reload);
        transaction
    }

    /// Expires a prior comparison before storage or after a grant hold.
    pub(in crate::session) fn expire_source_comparison(&mut self, reload: &mut Reload) {
        if matches!(reload.pending, Some(Pending::Question { .. })) {
            reload.pending = None;
            reload.deferred = None;
            self.permission_stopped("Permission comparison expired; current permissions retained.");
        }
    }

    pub(in crate::session) fn start_grant_reload(
        &mut self,
        answer: Seq,
        stored: Result<Stored, SourceError>,
    ) -> Result<(), SessionError> {
        let Some(mut reload) = self.reload.take() else {
            return Err(SessionError::GrantAnswer(answer));
        };
        let transaction = reload
            .transaction
            .as_mut()
            .ok_or(SessionError::GrantAnswer(answer))?;
        match stored {
            Err(error) => transaction.fail(&error.to_string()),
            Ok(stored) if !self.quitting => {
                transaction.phase = Phase::Loading(stored);
                reload.start(
                    self.source_version(reload.activity),
                    Arc::clone(&self.live.policy),
                    None,
                    Origin::Grant(answer),
                );
                self.emit(EventKind::Permissions(PermissionEvent::Loading));
            }
            Ok(_) => transaction.fail("rule activation was interrupted"),
        }
        self.reload = Some(reload);
        Ok(())
    }

    pub(in crate::session::reload) fn apply_source_ready(
        &mut self,
        reload: &mut Reload,
        ready: Ready,
        origin: Origin,
    ) -> Result<(), SessionError> {
        let Loaded {
            mut policy,
            commands,
            max_mode,
            diagnostics,
        } = ready.loaded;
        let diagnostics = diagnostics
            .iter()
            .map(|item| diagnostic_display(item, &self.redactor))
            .collect::<Result<Vec<_>, _>>()?;
        let grant = if let Origin::Grant(answer) = origin {
            Some((
                answer,
                self.closing_grant(reload, &mut policy, &commands, answer)?,
            ))
        } else {
            None
        };
        if grant.is_some() {
            self.publish_policy(policy)?;
            self.writer.sync_pending()?;
        } else if !same_policy_settings(&self.live.policy, &policy) {
            self.publish_policy(policy)?;
        }
        self.live.commands = Arc::new(commands);
        self.max_mode = max_mode;
        reload.deferred = ready.deferred;
        if let Some((answer, eligible)) = grant {
            let transaction = reload
                .transaction
                .as_mut()
                .ok_or(SessionError::GrantAnswer(answer))?;
            transaction.phase = Phase::Closed(Closed {
                answer,
                state: self.live.clone(),
                rule: eligible.map(|index| RuleRef {
                    policy: self.live.seq,
                    index,
                }),
                declined: self.live.policy.declined,
            });
        }
        self.emit(EventKind::Permissions(PermissionEvent::Applied {
            mode: self.live.policy.mode,
            max_mode: self.max_mode,
            diagnostics,
        }));
        Ok(())
    }

    fn closing_grant(
        &self,
        reload: &Reload,
        policy: &mut Policy,
        commands: &CommandRules,
        answer: Seq,
    ) -> Result<Option<u32>, SessionError> {
        let transaction = reload
            .transaction
            .as_ref()
            .filter(|transaction| transaction.answer == answer)
            .ok_or(SessionError::GrantAnswer(answer))?;
        let Phase::Loading(stored) = transaction.phase else {
            return Err(SessionError::GrantAnswer(answer));
        };
        let expected = self
            .records
            .iter()
            .find_map(|record| {
                if record.seq == answer {
                    if let RecordBody::ApprovalAnswered(answered) = &record.body {
                        answered.rule.as_ref()
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .ok_or(SessionError::GrantAnswer(answer))?;
        policy.source = ConfigSource::AlwaysAnswer;
        policy.from_answer = Some(SessionSeq {
            session: self.writer.session(),
            seq: answer,
        });
        policy.declined = match stored {
            Stored::Stored => None,
            Stored::Declined(reason) => Some(reason),
        };
        Ok(policy
            .declined
            .is_none()
            .then(|| {
                commands
                    .repository_allows()
                    .iter()
                    .find(|row| {
                        usize::try_from(row.index)
                            .ok()
                            .and_then(|index| policy.rules.get(index))
                            == Some(expected)
                    })
                    .map(|row| row.index)
            })
            .flatten())
    }
}
