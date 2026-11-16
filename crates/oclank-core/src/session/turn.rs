//! A turn: it reloads the rules and freezes its offering when it starts,
//! steps until it ends, and records how it ended.

use tokio_util::sync::CancellationToken;

use super::calls::Offering;
use super::{Session, SessionError, Totals, step};
use crate::record::{
    ContextSummary, OfferedTools, Record, RecordBody, Seq, TurnEnd, TurnFinished, TurnStarted,
    fitting,
};

/// A turn's recorded result or ownership stop awaiting final cancellation state.
pub(super) enum Stop {
    Finished(TurnEnd),
    Ownership,
}

impl From<TurnEnd> for Stop {
    fn from(reason: TurnEnd) -> Self {
        Self::Finished(reason)
    }
}

impl Stop {
    pub(super) const fn reason(self, cancelled: bool) -> TurnEnd {
        match (self, cancelled) {
            (Self::Finished(TurnEnd::Error), _) | (Self::Ownership, false) => TurnEnd::Error,
            (Self::Finished(_) | Self::Ownership, true) => TurnEnd::Cancelled,
            (Self::Finished(reason), false) => reason,
        }
    }
}

impl Session {
    /// Runs one turn: delivers the oldest waiting inputs that fit the list
    /// bound, then steps until the turn ends, and records how it ended.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NoInput`], [`SessionError::TurnOpen`] or
    /// [`SessionError::OwnershipAcknowledgement`] with nothing written.
    /// Execution errors may leave the turn open. No further turn is
    /// dispatched after these failures; the caller ends the process, and
    /// resume settles any unfinished work.
    pub async fn run_turn(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let replay = self.fold()?;
        if let Some(turn) = replay.open_turn {
            return Err(SessionError::TurnOpen(turn));
        }
        if let Some(op) = super::ownership::pending(&replay) {
            return Err(SessionError::OwnershipAcknowledgement(op));
        }
        let mut inputs = replay.queued_inputs;
        inputs.truncate(fitting(&inputs));
        if inputs.is_empty() {
            return Err(SessionError::NoInput);
        }
        self.reload_rules();
        self.load_guidance();
        self.take_next_model();
        let turn = replay.turn + 1;
        self.start_turn(turn, inputs)?;
        let mut totals = Totals::default();
        #[cfg(feature = "test-support")]
        if let Some(fixture) = self.command_fixture.take() {
            self.test_command_output(fixture, cancel).await?;
            return self.finish_turn(turn, &totals, TurnEnd::Completed.into(), cancel);
        }
        let reason = loop {
            if totals.steps == self.max_steps {
                break Stop::Finished(TurnEnd::MaxSteps);
            }
            if let step::Next::End(reason) = self.step(cancel, &mut totals).await? {
                break reason;
            }
        };
        self.finish_turn(turn, &totals, reason, cancel)
    }

    /// Records how a started turn ended, once its calls stopped running.
    pub(super) fn finish_turn(
        &mut self,
        turn: u32,
        totals: &Totals,
        reason: Stop,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let reason = reason.reason(cancel.is_cancelled());
        let finished = TurnFinished {
            turn,
            reason,
            steps: totals.steps,
            usage: totals.usage,
            cost_usd: totals.cost,
        };
        self.append(RecordBody::TurnFinished(finished))?;
        Ok(finished)
    }

    /// Freezes the turn's offering and writes the `turn_started` that
    /// delivers `inputs`, its context sized by the request the turn's first
    /// step will send. A model that takes no tools is offered none.
    pub(super) fn start_turn(&mut self, turn: u32, inputs: Vec<Seq>) -> Result<(), SessionError> {
        self.touched_this_turn.clear();
        self.offering = if self.capabilities().tools {
            Offering::of(self.files.as_ref(), self.shell.as_ref(), self.policy.mode)
        } else {
            None
        };
        let names = self.offering.as_ref().map(Offering::names);
        #[cfg(feature = "test-support")]
        let names = if self.command_fixture.is_some() {
            Some(vec!["shell".into()])
        } else {
            names
        };
        let mut started = TurnStarted {
            tools: Some(OfferedTools::new(names.unwrap_or_default())?),
            turn,
            inputs,
            policy: self.policy_seq,
            bindings: self.bindings,
            depth: 0,
            context: ContextSummary {
                prefix_hash: self.prefix_hash(),
                estimated_tokens: 0,
            },
        };
        // The fold delivers inputs only at their `turn_started`, so the size
        // is measured with a copy of this one in place, then taken out again.
        self.records.push(Record {
            seq: self.writer.next_seq(),
            at: String::new(),
            body: RecordBody::TurnStarted(started.clone()),
            redacted: false,
        });
        let replay = self.fold();
        self.records.pop();
        let request = self.request(replay?.conversation, &self.capabilities(), Seq(0));
        started.context.estimated_tokens =
            self.active.provider.estimate_input_tokens(&request).tokens;
        self.append(RecordBody::TurnStarted(started))?;
        Ok(())
    }
}
