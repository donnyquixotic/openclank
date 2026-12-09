//! `/plan`: the model explores in read-only mode and proposes a plan, and
//! accepting it brings back the mode from before and starts the work, after
//! replacing every turn so far with the plan when you ask for a clear
//! start. The plan is the model's last reply.

use super::compact::text_of;
use super::{Refusal, Session, SessionError};
use crate::record::{Compacted, InputSource, InputState, Op, PermissionMode, RecordBody};

/// What accepting a plan sends the model, recorded as typed input.
pub const IMPLEMENT: &str = "The plan is accepted, and the session is back in the mode it was in before planning. Implement it now.";

impl Session {
    /// Switches to read-only mode, remembering the mode to come back to,
    /// and records `text` as input, queued while a turn runs.
    pub(super) fn plan(&mut self, text: String, running: bool) -> Result<(), SessionError> {
        if self.planned_from.is_none() {
            self.planned_from = Some(self.mode());
        }
        self.change_mode(PermissionMode::ReadOnly)?;
        let state = if running {
            InputState::Queued
        } else {
            InputState::Immediate
        };
        self.record_input(text, InputSource::Tui, state).map(drop)
    }

    /// Starts the accepted plan's work, when a plan was accepted.
    pub(super) fn accept_plan_if_asked(&mut self) -> Result<(), SessionError> {
        let Some(clear) = self.plan_accepted.take() else {
            return Ok(());
        };
        let Some(mode) = self.planned_from else {
            return self.refuse(Refusal::Plan, "No plan is waiting: /plan starts one.");
        };
        if clear {
            let Some((op, plan)) = self.last_reply() else {
                return self.refuse(Refusal::Plan, "There is no plan to start from yet.");
            };
            let kept_from = self.fold()?.turn + 1;
            self.append(RecordBody::Compacted(Compacted {
                op,
                kept_from,
                summary: plan,
            }))?;
        }
        self.planned_from = None;
        self.change_mode(mode)?;
        self.record_input(
            IMPLEMENT.to_owned(),
            InputSource::Tui,
            InputState::Immediate,
        )
        .map(drop)
    }

    /// The request that wrote the model's last reply, and its text.
    fn last_reply(&self) -> Option<(Op, String)> {
        self.records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::ModelOutput(output) => Some((output.op, text_of(&output.content)))
                    .filter(|(_, text)| !text.trim().is_empty()),
                _ => None,
            })
    }
}
