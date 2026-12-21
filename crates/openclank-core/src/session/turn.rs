//! A turn: it reloads the rules, finds the skills and agents again and
//! freezes its offering when it starts, steps until it ends, and records
//! how it ended.

use std::fs;
use std::io;

use tokio_util::sync::CancellationToken;

use super::calls::{Delegation, Offering};
use super::{Session, SessionError, Totals, step};
use crate::hash::ContentHash;
use crate::record::{FileAtEnd, RecordBody, Seq, TurnEnd, TurnFiles, TurnFinished, TurnStarted};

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
        if conversation.queued.is_empty() && !conversation.reports_queued {
            return Err(SessionError::NoInput);
        }
        if self.parent.is_none() {
            self.reload_rules()?;
            self.find_again();
        }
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
            if let step::Next::End(reason) = self.step(cancel, &mut totals).await? {
                break reason;
            }
        };
        // Your `Stop` hooks run inside the turn, so a cancel stops them.
        if reason == TurnEnd::Completed && self.parent.is_none() {
            self.count_idle_turn();
            self.at_turn_end(cancel).await?;
        }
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
        self.record_turn_files(turn)?;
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

    /// Records what each file the turn's writes changed holds now, as
    /// `/undo` compares it later.
    fn record_turn_files(&mut self, turn: u32) -> Result<(), SessionError> {
        if self.changed_this_turn.is_empty() {
            return Ok(());
        }
        // A file that can't be read now has no entry, so `/undo` asks
        // about it.
        let files = self
            .changed_this_turn
            .iter()
            .filter_map(|(path, &op)| {
                let hash = match fs::read(path) {
                    Ok(bytes) => Some(ContentHash::of(&bytes).as_str().to_owned()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(_) => return None,
                };
                Some(FileAtEnd { op, hash })
            })
            .collect();
        self.append(RecordBody::TurnFiles(TurnFiles { turn, files }))?;
        Ok(())
    }

    /// Freezes the turn's offering and writes the `turn_started` that
    /// delivers `inputs`. A model that takes no tools is offered none.
    pub(super) fn start_turn(&mut self, turn: u32, inputs: Vec<Seq>) -> Result<(), SessionError> {
        self.changed_this_turn.clear();
        self.offering = if self.capabilities().tools {
            Offering::of(
                self.files.as_ref(),
                self.shell.as_ref(),
                self.fetcher.as_ref(),
                self.mcp.as_ref(),
                Delegation {
                    agents: &self.agents,
                    at_once: self.max_agents,
                },
                self.mode(),
                self.agent_tools.as_deref(),
            )
        } else {
            None
        };
        self.append(RecordBody::TurnStarted(TurnStarted {
            turn,
            inputs,
            mode: self.mode(),
            model: self.active.binding(),
        }))?;
        Ok(())
    }
}
