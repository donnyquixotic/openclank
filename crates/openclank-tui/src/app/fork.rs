//! `/fork`: continue in a copy of the conversation, whole or up to one of
//! your messages that began a turn, leaving the original as it is. The
//! message picked goes into the new session's input, unsent.

use std::iter;

use openclank_core::frontend::Command;
use openclank_core::record::{Goal, InputSource, InputState, Record, RecordBody, Seq};
use openclank_core::session::IMPLEMENT;

use super::{App, Open, Picking};
use crate::command;
use crate::picker::Picker;

/// What `/fork` can go back to, and what waits for the fork it asked for.
#[derive(Default)]
pub(super) struct Fork {
    /// Your messages that began a turn, oldest first: where each one's copy
    /// ends, and what goes into its input.
    points: Vec<(Seq, String)>,
    /// The goal set just before the next message, which forking from that
    /// message leaves out.
    goal_set: Option<Seq>,
    /// The message picked for the fork's input, which the fork takes once
    /// written.
    draft: Option<String>,
}

impl Fork {
    /// Notes `record`'s message, if it began a turn, as one `/fork` can go
    /// back to: as typed, or as `/goal` and its condition for the one that
    /// follows a goal set. That one's fork leaves out the goal too.
    pub(super) fn note(&mut self, record: &Record) {
        match &record.body {
            RecordBody::Goal(Goal::Set { .. }) => self.goal_set = Some(record.seq),
            RecordBody::UserInput(input) => {
                let goal_set = self.goal_set.take();
                let began_turn = input.state == InputState::Immediate
                    && matches!(
                        input.source,
                        InputSource::Tui | InputSource::Stdin | InputSource::ExecArg
                    )
                    && input.command().is_none()
                    && input.text != IMPLEMENT;
                if began_turn {
                    self.points.push(match goal_set {
                        Some(set) => (set, format!("/goal {}", input.text)),
                        None => (record.seq, command::as_typed(&input.text).into_owned()),
                    });
                }
            }
            _ => {}
        }
    }

    /// The message picked, for the input of the fork now written.
    pub(super) const fn take_draft(&mut self) -> Option<String> {
        self.draft.take()
    }
}

impl App {
    /// Opens `/fork`'s list, from here and then your messages, newest
    /// first; or says what to wait for while something runs. Nothing is
    /// sent until an item is picked.
    pub(super) fn open_fork(&mut self) -> Option<Command> {
        if self.busy("/fork") {
            return None;
        }
        let messages = self.fork.points.iter().rev().map(|(_, text)| {
            let line = text.lines().next().unwrap_or_default();
            format!("Your message: {line}")
        });
        let items = iter::once("From here".to_owned()).chain(messages).collect();
        self.picker = Picker::new("Continue in a copy of the conversation:", items, 0)
            .map(|picker| Open::Picker(picker.filtered(Some("message")), Picking::Fork));
        None
    }

    /// The fork the item at `index` of `/fork`'s list asks for: the whole
    /// conversation, or up to before a message, which then waits in the
    /// new session's input.
    pub(super) fn fork_from(&mut self, index: usize) -> Option<Command> {
        if self.busy("/fork") {
            return None;
        }
        let Some(back) = index.checked_sub(1) else {
            self.fork.draft = None;
            return Some(Command::Fork { at: None });
        };
        let (at, text) = self.fork.points.iter().rev().nth(back)?.clone();
        self.fork.draft = Some(text);
        Some(Command::Fork { at: Some(at) })
    }
}
