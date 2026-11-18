//! Resuming a session: the conversation is rebuilt from its records, and
//! whatever the session ended in the middle of is closed. A call whose
//! intent was written may have completed, and the model is told so; one
//! that never reached its intent is answered as not run. Nothing reruns,
//! and input queued before the end is given back, unsent. The session then
//! goes on in the current mode, on the current model.

use super::{EventSink, Session, SessionError, Setup};
use crate::frontend::EventKind;
use crate::record::{
    CommandRan, InputReturned, ModeSet, ModelSet, OpenCall, Opened, RecordBody, Seq, Spending,
    ToolCall, ToolOutcome, ToolStatus, TurnEnd, TurnFinished, Usage,
};

/// What the model is told of a call that may have run.
const INTERRUPTED: &str = "The session ended while this call was running, so it may have completed. Check its effect before running it again.";

/// What a `!command` the session ended during says: you and the model see
/// it, and it never runs again by itself.
const INTERRUPTED_COMMAND: &str = "The session ended while it was running, so it may have completed. Check its effect before running it again.";

/// What a `!command` queued when the session ended says.
const COMMAND_NOT_RUN: &str = "The session ended before it ran, so it did not run.";

/// What the model is told of a call that never ran.
const NOT_RUN: &str = "The session ended before this call ran.";

impl Session {
    /// Resumes the session `opened` holds, closing what it left open.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Binding`] or [`SessionError::WrongEndpoint`]
    /// for a session model this build cannot use, with nothing written, and
    /// [`SessionError::Write`] when a record cannot be written.
    pub fn resume(opened: Opened, setup: Setup, events: EventSink) -> Result<Self, SessionError> {
        let Opened { writer, records } = opened;
        let mut session = Self::new(writer, records, setup, events)?;
        let left = session.fold()?;
        session.append(RecordBody::Resumed)?;
        for call in left.open_calls {
            session.close(call)?;
        }
        if let Some(turn) = left.open_turn {
            session.append(RecordBody::TurnFinished(TurnFinished {
                turn,
                reason: TurnEnd::Interrupted,
                steps: 0,
                usage: Usage::default(),
                cost_usd: Spending::default(),
            }))?;
        }
        // A `!command` is never given back, where it could join a message
        // into one draft: one that started without an end is closed as one
        // that may have completed, and one that never started as not run.
        // Each then waits for the next turn to deliver, as one that ran does.
        let closed = left
            .interrupted
            .iter()
            .map(|&input| (input, INTERRUPTED_COMMAND))
            .chain(
                left.commands
                    .iter()
                    .map(|(input, _)| (*input, COMMAND_NOT_RUN)),
            );
        let mut commands = left.ran.clone();
        for (input, text) in closed {
            session.append(RecordBody::CommandRan(CommandRan {
                input,
                exit: None,
                text: text.to_owned(),
            }))?;
            commands.push(input);
        }
        let returned: Vec<Seq> = left
            .queued
            .into_iter()
            .filter(|seq| !commands.contains(seq))
            .collect();
        if !returned.is_empty() {
            let text = session.texts(&returned);
            session.append(RecordBody::InputReturned(InputReturned {
                inputs: returned,
                text,
            }))?;
        }
        session.append(RecordBody::Mode(ModeSet { mode: session.mode }))?;
        session.emit(EventKind::Meter(left.spent));
        let model = session.active.binding();
        if left.model.as_ref() != Some(&model) {
            session.append(RecordBody::Model(ModelSet { model }))?;
        }
        Ok(session)
    }

    /// The texts of the `user_input` records `inputs` names, a blank line
    /// between each.
    fn texts(&self, inputs: &[Seq]) -> String {
        self.records
            .iter()
            .filter(|record| inputs.contains(&record.seq))
            .filter_map(|record| match &record.body {
                RecordBody::UserInput(input) => Some(input.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Answers a call the session ended without answering.
    fn close(&mut self, call: OpenCall) -> Result<(), SessionError> {
        let op = if let Some(op) = call.op {
            op
        } else {
            let op = self.writer.next_seq();
            self.append(RecordBody::ToolCall(ToolCall {
                op,
                call_id: call.call_id,
                tool: call.tool,
                args_display: String::new(),
            }))?
        };
        let (status, result) = if call.started {
            (ToolStatus::Interrupted, INTERRUPTED)
        } else {
            (ToolStatus::NotExecuted, NOT_RUN)
        };
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: result.to_owned(),
            edit: None,
        }))?;
        Ok(())
    }
}
