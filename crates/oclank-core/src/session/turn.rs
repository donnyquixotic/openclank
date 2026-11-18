//! A turn: it reloads the rules and freezes its offering when it starts,
//! steps until it ends, and records how it ended.

use tokio_util::sync::CancellationToken;

use super::calls::Offering;
use super::{Session, SessionError, Totals, step};
use crate::record::{RecordBody, Seq, TurnEnd, TurnFinished, TurnStarted};

impl Session {
    /// Runs one turn: delivers every waiting input, then steps until the
    /// turn ends, and records how it ended.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NoInput`] or [`SessionError::TurnOpen`] with
    /// nothing written.
    /// Execution errors may leave the turn open. No further turn is
    /// dispatched after these failures; the caller ends the process, and
    /// resume closes any unfinished work.
    pub async fn run_turn(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let conversation = self.fold()?;
        if let Some(turn) = conversation.open_turn {
            return Err(SessionError::TurnOpen(turn));
        }
        if conversation.queued.is_empty() {
            return Err(SessionError::NoInput);
        }
        self.reload_rules();
        self.load_skills(&conversation.queued)?;
        self.load_guidance();
        self.take_next_model();
        let turn = conversation.turn + 1;
        let inputs = conversation.queued;
        self.start_turn(turn, inputs.clone())?;
        // Inside the turn, so reading them shows as work and a cancel stops it.
        self.attach_files(&inputs, cancel).await?;
        let mut totals = Totals::default();
        let reason = loop {
            if totals.steps == self.max_steps {
                break TurnEnd::MaxSteps;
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
        reason: TurnEnd,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let reason = match reason {
            TurnEnd::Error => TurnEnd::Error,
            _ if cancel.is_cancelled() => TurnEnd::Cancelled,
            reason => reason,
        };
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
    /// delivers `inputs`. A model that takes no tools is offered none.
    pub(super) fn start_turn(&mut self, turn: u32, inputs: Vec<Seq>) -> Result<(), SessionError> {
        self.touched_this_turn.clear();
        self.offering = if self.capabilities().tools {
            Offering::of(
                self.files.as_ref(),
                self.shell.as_ref(),
                self.fetcher.as_ref(),
                self.mode,
            )
        } else {
            None
        };
        self.append(RecordBody::TurnStarted(TurnStarted {
            turn,
            inputs,
            mode: self.mode,
            model: self.active.binding(),
        }))?;
        Ok(())
    }
}
