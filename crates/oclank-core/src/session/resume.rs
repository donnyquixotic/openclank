//! Resuming a session: the conversation is rebuilt from its records, and
//! whatever the session ended in the middle of is closed. A call whose
//! intent was written may have completed, and the model is told so; one
//! that never reached its intent is answered as not run, and a background
//! command with no recorded end may still be running. Nothing reruns, and
//! input queued before the end is given back, unsent. The session then
//! goes on in the current mode, on the current model.

use std::path::Path;
use std::sync::{Arc, Mutex};

use super::{EventSink, Session, SessionError, Setup};
use crate::frontend::EventKind;
use crate::record::{
    AgentEnding, AgentReport, BackgroundCommandEnded, CommandEnding, CommandRan, InputReturned,
    ModeSet, ModelSet, Op, OpenCall, Opened, Record, RecordBody, Seq, SessionId, Spending,
    ToolCall, ToolOutcome, ToolStatus, TurnEnd, TurnFinished, Usage,
};
use crate::tools::DelegateArgs;
use crate::workspace::worktree::Worktree;

/// What the model is told of a call that may have run.
const INTERRUPTED: &str = "The session ended while this call was running, so it may have completed. Check its effect before running it again.";

/// What a `!command` the session ended during says: you and the model see
/// it, and it never runs again by itself.
const INTERRUPTED_COMMAND: &str = "The session ended while it was running, so it may have completed. Check its effect before running it again.";

/// What the model is told of a delegation that may have run.
const INTERRUPTED_DELEGATION: &str = "The session ended while this agent was running, so it may have completed and changed files. Check them before delegating again.";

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
        let roles = setup.roles.clone();
        let mut session = Self::new(writer, records, setup, Arc::new(Mutex::new(events)))?;
        let left = session.fold()?;
        session.append(RecordBody::Resumed)?;
        session.open_roles(&roles)?;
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
        session.report_interrupted_agents()?;
        session.resume_team()?;
        session.report_interrupted_commands()?;
        session.name_checkouts_left()?;
        // A `!command` that started without an end is closed as one that may
        // have completed; it waits for the next turn, as one that ran does.
        for &input in &left.interrupted {
            session.append(RecordBody::CommandRan(CommandRan {
                input,
                exit: None,
                text: INTERRUPTED_COMMAND.to_owned(),
            }))?;
        }
        // The rest is given back unsent, messages before commands: a draft
        // that starts with a message goes to the model as text, so no Enter
        // runs a message as a command.
        let unstarted: Vec<Seq> = left.commands.iter().map(|(input, _)| *input).collect();
        let returned: Vec<Seq> = left
            .queued
            .iter()
            .copied()
            .filter(|seq| {
                !left.ran.contains(seq)
                    && !left.interrupted.contains(seq)
                    && !unstarted.contains(seq)
            })
            .chain(unstarted.iter().copied())
            .collect();
        if !returned.is_empty() {
            let text = session.texts(&returned);
            session.append(RecordBody::InputReturned(InputReturned {
                inputs: returned,
                text,
            }))?;
        }
        session.append(RecordBody::Mode(ModeSet {
            mode: session.mode(),
        }))?;
        session.emit(EventKind::Meter(left.spent));
        let caps = session.capabilities();
        session.emit_context(left.context, &caps);
        let model = session.active.binding();
        if left.model.as_ref() != Some(&model) {
            session.append(RecordBody::Model(ModelSet { model }))?;
        }
        Ok(session)
    }

    /// Records each background command that has no recorded end as
    /// interrupted, possibly still running, its start's outcome written or
    /// not; the end waits for the next turn.
    fn report_interrupted_commands(&mut self) -> Result<(), SessionError> {
        let interrupted: Vec<BackgroundCommandEnded> = unended_commands(&self.records)
            .into_iter()
            .map(|(op, command)| BackgroundCommandEnded {
                op,
                ending: CommandEnding::Interrupted,
                exit: None,
                text: format!(
                    "The session ended while the background command command-{op} `{command}` ran, without recording its end, so it may still be running. Nothing restarted it."
                ),
            })
            .collect();
        for ended in interrupted {
            self.append(RecordBody::BackgroundCommandEnded(ended))?;
        }
        Ok(())
    }

    /// What the model is told of the background commands the agent `child`
    /// started that have no recorded end, which may still be running; empty
    /// when there are none.
    fn commands_left(&self, child: SessionId) -> String {
        let records = match crate::record::read(self.writer.sessions(), child) {
            Ok(records) => records,
            Err(error) => {
                return format!(
                    "\n\nIts records couldn't be read ({error}), so a background command it started may still be running."
                );
            }
        };
        let left: Vec<String> = unended_commands(&records)
            .into_iter()
            .map(|(op, command)| format!("command-{op} `{command}`"))
            .collect();
        if left.is_empty() {
            return String::new();
        }
        format!(
            "\n\nThese background commands it started have no recorded end, so they may still be running: {}.",
            left.join(", ")
        )
    }

    /// Reports each background agent that has no report as interrupted; the
    /// report waits for the next turn.
    fn report_interrupted_agents(&mut self) -> Result<(), SessionError> {
        let unreported: Vec<AgentReport> = self
            .records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::Delegated(delegated) => Some(delegated),
                _ => None,
            })
            .filter_map(|delegated| {
                let label = delegated.label.clone()?;
                let reported = self.records.iter().any(|record| {
                    matches!(&record.body, RecordBody::AgentReport(report)
                        if report.child == delegated.child)
                });
                if reported {
                    return None;
                }
                // A writer's checkout stays, with what it changed so far.
                let (files, kept) = delegated.checkout.as_ref().map_or_else(
                    || (Vec::new(), String::new()),
                    |checkout| {
                        let tree = Worktree::at(
                            Path::new(&checkout.path),
                            &checkout.branch,
                            &checkout.base,
                        );
                        super::background::changes(&tree, false)
                    },
                );
                let running = self.commands_left(delegated.child);
                let tasks = if delegated.teammate {
                    self.tasks_returned(&label)
                } else {
                    String::new()
                };
                Some(AgentReport {
                    child: delegated.child,
                    label,
                    ending: AgentEnding::Interrupted,
                    text: format!("{}{kept}{running}{tasks}", super::background::INTERRUPTED),
                    files,
                })
            })
            .collect();
        for report in unreported {
            self.append(RecordBody::AgentReport(report))?;
        }
        Ok(())
    }

    /// The texts of the `user_input` records `inputs` names, in that order,
    /// a blank line between each.
    fn texts(&self, inputs: &[Seq]) -> String {
        inputs
            .iter()
            .filter_map(|seq| {
                self.records
                    .iter()
                    .find(|record| record.seq == *seq)
                    .and_then(|record| match &record.body {
                        RecordBody::UserInput(input) => Some(input.text.as_str()),
                        _ => None,
                    })
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Answers a call the session ended without answering.
    fn close(&mut self, call: OpenCall) -> Result<(), SessionError> {
        let delegation = call.tool == DelegateArgs::NAME;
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
            let result = if delegation {
                let child = self.records.iter().find_map(|record| match &record.body {
                    RecordBody::Delegated(delegated) if delegated.op == op => Some(delegated.child),
                    _ => None,
                });
                let running = child.map(|child| self.commands_left(child));
                format!("{INTERRUPTED_DELEGATION}{}", running.unwrap_or_default())
            } else {
                INTERRUPTED.to_owned()
            };
            (ToolStatus::Interrupted, result)
        } else {
            (ToolStatus::NotExecuted, NOT_RUN.to_owned())
        };
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result,
            edit: None,
        }))?;
        Ok(())
    }
}

/// The background commands `records` started with no recorded end, each
/// with its command as written: a `shell` call with `background` writes
/// its intent only as the command starts.
fn unended_commands(records: &[Record]) -> Vec<(Op, &str)> {
    let ended = |op: Op| {
        records.iter().any(|record| {
            matches!(&record.body, RecordBody::BackgroundCommandEnded(ended) if ended.op == op)
        })
    };
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolIntent(intent)
                if intent.tool == "shell"
                    && intent.args.get("background") == Some(&true.into()) =>
            {
                let command = intent
                    .args
                    .get("command")
                    .and_then(serde_json::Value::as_str);
                Some((intent.op, command.unwrap_or_default()))
            }
            _ => None,
        })
        .filter(|&(op, _)| !ended(op))
        .collect()
}
