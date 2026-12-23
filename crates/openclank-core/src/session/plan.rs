//! `/plan`: the model explores in read mode and proposes a plan, and
//! accepting it brings back the mode from before and starts the work, after
//! replacing every turn so far with the plan when you ask for a clear
//! start. The plan is the model's last reply.

use super::compact::text_of;
use super::{Refusal, Session, SessionError};
use crate::permissions::ModeChoice;
use crate::record::{Compacted, InputSource, InputState, Op, PermissionMode, RecordBody};

/// What accepting a plan sends the model, recorded as typed input.
pub const IMPLEMENT: &str = "The plan is accepted, and the session is back in the mode it was in before planning. Implement it now.";

/// Whether a plan is being made, and whether one was accepted. A plan can be
/// accepted after planning was left: it's refused once no turn runs.
#[derive(Default)]
pub(super) struct Planning {
    /// The mode before `/plan`, while planning.
    from: Option<ModeChoice>,
    /// Set by accepting a plan, with whether to clear the context first:
    /// the work starts once no turn runs.
    accepted: Option<bool>,
}

impl Planning {
    pub(super) const fn is_on(&self) -> bool {
        self.from.is_some()
    }

    /// Starts planning from `mode`; planning again keeps the first one.
    fn start(&mut self, mode: ModeChoice) {
        self.from.get_or_insert(mode);
    }

    pub(super) const fn leave(&mut self) {
        self.from = None;
    }

    pub(super) const fn accept(&mut self, clear: bool) {
        self.accepted = Some(clear);
    }
}

impl Session {
    /// Switches to read mode, remembering the mode to come back to,
    /// and records `text` as input, queued while a turn runs.
    pub(super) fn plan(&mut self, text: String, running: bool) -> Result<(), SessionError> {
        self.planning.start(self.mode_choice());
        self.change_mode(PermissionMode::Read.into())?;
        let state = if running {
            InputState::Queued
        } else {
            InputState::Immediate
        };
        self.record_input(text, InputSource::Tui, state).map(drop)
    }

    /// Starts the accepted plan's work, when a plan was accepted.
    pub(super) fn accept_plan_if_asked(&mut self) -> Result<(), SessionError> {
        let Some(clear) = self.planning.accepted.take() else {
            return Ok(());
        };
        let Some(mode) = self.planning.from else {
            return self.refuse(Refusal::Plan, "No plan is waiting: /plan starts one.");
        };
        let plan = if clear {
            let Some(plan) = self.last_reply() else {
                return self.refuse(Refusal::Plan, "There is no plan to start from yet.");
            };
            Some(plan)
        } else {
            None
        };
        if !self.change_mode(mode)? {
            return Ok(());
        }
        self.planning.leave();
        if let Some((op, summary)) = plan {
            let kept_from = self.fold()?.turn + 1;
            self.append(RecordBody::Compacted(Compacted {
                op,
                kept_from,
                summary,
            }))?;
        }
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
