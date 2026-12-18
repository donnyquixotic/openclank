//! `/fork`: continue in a copy of the conversation, whole or up to one of
//! your messages that began a turn, leaving the original as it is. The
//! message picked goes into the new session's input, unsent.

use std::iter;

use openclank_core::frontend::Command;
use openclank_core::record::{Goal, InputSource, InputState, Record, RecordBody};
use openclank_core::session::IMPLEMENT;

use super::{App, Open, Picking};
use crate::command;
use crate::picker::Picker;

/// What `/fork` says while something runs.
const WAIT: &str = "Wait until no turn, agent or background command runs and no message waits to be sent, or stop them, then /fork again.";

impl App {
    /// Notes a message of `record` that began a turn, which `/fork` can go
    /// back to, with what goes into the input then: the message as typed,
    /// or `/goal` and its condition for the input that follows a goal set,
    /// whose fork also leaves out the goal.
    pub(super) fn fork_point(&mut self, record: &Record) {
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
                    self.fork_points.push(match goal_set {
                        Some(set) => (set, format!("/goal {}", input.text)),
                        None => (record.seq, command::as_typed(&input.text).into_owned()),
                    });
                }
            }
            _ => {}
        }
    }

    /// Opens `/fork`'s list, from here and then your messages, newest
    /// first; or says what to wait for while something runs. Nothing is
    /// sent until an item is picked.
    pub(super) fn open_fork(&mut self) -> Option<Command> {
        if self.busy() {
            return None;
        }
        let messages = self.fork_points.iter().rev().map(|(_, text)| {
            let line = text.lines().next().unwrap_or_default();
            format!("Your message: {line}")
        });
        let items = iter::once("From here".to_owned()).chain(messages).collect();
        self.picker = Picker::new("Continue in a copy of the conversation:", items, 0)
            .map(|picker| Open::Picker(picker, Picking::Fork));
        None
    }

    /// The fork the item at `index` of `/fork`'s list asks for: the whole
    /// conversation, or up to before a message, which then waits in the
    /// new session's input.
    pub(super) fn fork_from(&mut self, index: usize) -> Option<Command> {
        if self.busy() {
            return None;
        }
        let Some(back) = index.checked_sub(1) else {
            self.fork_draft = None;
            return Some(Command::Fork { at: None });
        };
        let (at, text) = self.fork_points.iter().rev().nth(back)?.clone();
        self.fork_draft = Some(text);
        Some(Command::Fork { at: Some(at) })
    }

    /// Whether a turn, an agent or a background command runs, or a message
    /// waits to be sent, which `/fork` waits for, saying so.
    fn busy(&mut self) -> bool {
        let busy = self.working()
            || self.agents_running() > 0
            || self.commands_running() > 0
            || self.transcript.holds_input();
        if busy {
            self.transcript.notice(&[WAIT]);
        }
        busy
    }

    /// The message to put in the fork's input, once this session ended for
    /// it.
    pub const fn take_fork_draft(&mut self) -> Option<String> {
        self.fork_draft.take()
    }
}
