//! Your hooks at a session's three points: before and after each call a
//! hook sees, and when the session's turn ends. Each run is recorded; what
//! a hook says is redacted, and bounded as a tool's result is.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::goal::IDLE_TURNS;
use super::{Session, SessionError};
use crate::hooks::{self, Answer, Event};
use crate::record::{
    GoalStop, HookRan, HookResult, InputSource, InputState, JsonObject, Op, RecordBody,
};
use crate::tools::Stop;

/// What a call refused by a hook tells the model, as C3 has it.
const REFUSED: &str = "One of the user's hooks refused this call. Don't try to get around the refusal with another tool or command; ask the user if it's needed.";

/// What the `Stop` hooks ask of the turn that ended.
pub(super) enum AtStop {
    /// Another turn, starting with this reason.
    Continue(String),
    /// The turn ends here, and a goal pauses.
    End,
}

impl Session {
    /// Runs the `PreToolUse` hooks for the call `op`, provider id `id`, to
    /// `name` with `args`; returns what the model is told when one refuses.
    pub(super) async fn hooks_before(
        &mut self,
        (op, id): (Op, &str),
        name: &str,
        args: &JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, SessionError> {
        let Some((tool, input)) = self.hooks.tool(name, args) else {
            return Ok(None);
        };
        let fields = json!({ "tool_name": tool, "tool_use_id": id, "tool_input": input });
        let answers = self
            .run_hooks(Event::PreToolUse, Some(op), Some(&tool), fields, cancel)
            .await?;
        Ok(answers.into_iter().find_map(|answer| match answer {
            Answer::Block(reason) => Some(format!("{REFUSED} Its reason: {reason}")),
            _ => None,
        }))
    }

    /// Runs the `PostToolUse` hooks for the call `op` once it has its
    /// result; what they say joins the result.
    pub(super) async fn hooks_after(
        &mut self,
        (op, id): (Op, &str),
        name: &str,
        args: &JsonObject,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some((tool, input)) = self.hooks.tool(name, args) else {
            return Ok(());
        };
        let response = self
            .records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::ToolOutcome(outcome) if outcome.op == op => {
                    Some(outcome.result.clone())
                }
                _ => None,
            });
        let fields = json!({
            "tool_name": tool,
            "tool_use_id": id,
            "tool_input": input,
            "tool_response": response.unwrap_or_default(),
        });
        self.run_hooks(Event::PostToolUse, Some(op), Some(&tool), fields, cancel)
            .await
            .map(drop)
    }

    /// Runs the `Stop` hooks as the session's turn ends; `continued`
    /// says whether a `Stop` hook started that turn. An end wins over a
    /// continuation, as in Codex.
    pub(super) async fn hooks_at_stop(
        &mut self,
        continued: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<AtStop>, SessionError> {
        let last = self.last_reply_text();
        let fields = json!({ "stop_hook_active": continued, "last_assistant_message": last });
        let answers = self
            .run_hooks(Event::Stop, None, None, fields, cancel)
            .await?;
        if answers.contains(&Answer::End) {
            return Ok(Some(AtStop::End));
        }
        Ok(answers.into_iter().find_map(|answer| match answer {
            Answer::Block(reason) => Some(AtStop::Continue(reason)),
            _ => None,
        }))
    }

    /// Runs `event`'s hooks for `tool`, one after another, each with the
    /// session's fields and `fields` on its input, and records each run.
    async fn run_hooks(
        &mut self,
        event: Event,
        op: Option<Op>,
        tool: Option<&str>,
        fields: Value,
        cancel: &CancellationToken,
    ) -> Result<Vec<Answer>, SessionError> {
        let Some(runner) = self.hook_runner.clone() else {
            return Ok(Vec::new());
        };
        // A snapshot, so the hooks stay borrowed while the session records.
        let hooks = Arc::clone(&self.hooks);
        let mut input = json!({
            "session_id": self.writer.session().to_string(),
            "transcript_path": self.writer.records_path(),
            "cwd": self.workspace,
            "hook_event_name": event.name(),
        });
        if let Some(agent) = &self.agent_type {
            input["agent_type"] = json!(agent);
        }
        if let (Some(input), Value::Object(fields)) = (input.as_object_mut(), fields) {
            input.extend(fields);
        }
        let input = input.to_string().into_bytes();
        let folder = PathBuf::from(&self.workspace);
        let mut answers = Vec::new();
        for hook in hooks.matching(event, tool) {
            // Stopped, the hooks still to run don't start.
            if cancel.is_cancelled() {
                break;
            }
            let stop = Stop::new(cancel.clone(), Instant::now() + hook.timeout);
            let (runner, command, input, folder) = (
                Arc::clone(&runner),
                hook.command.clone(),
                input.clone(),
                folder.clone(),
            );
            let began = Instant::now();
            let ran = self
                .on_worker(cancel, move || runner.run(&command, &folder, &input, &stop))
                .await?;
            // Bounded and redacted once, for its effect and its record alike.
            let answer = match ran.map_or_else(
                |error| Answer::Failed(error.to_string()),
                |exit| hooks::answer(event, &exit),
            ) {
                Answer::Block(text) => Answer::Block(self.bounded(&text)),
                Answer::Context(text) => Answer::Context(self.bounded(&text)),
                Answer::Failed(why) => Answer::Failed(self.bounded(&why)),
                other => other,
            };
            let result = hook_result(event, &answer);
            self.append(RecordBody::HookRan(HookRan {
                op,
                event: event.name().to_owned(),
                command: self.redactor.redact(&hook.command).into_owned(),
                result,
                duration_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            }))?;
            answers.push(answer);
        }
        Ok(answers)
    }

    /// Runs the `Stop` hooks as the session's turn ends, still inside it
    /// so a cancel stops them and drops what they asked: a continuation
    /// waits to start the next turn with its reason, unless the turns have
    /// made no progress, which pauses a goal too; an end pauses a goal.
    pub(super) async fn at_turn_end(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        if self.hooks.stop.is_empty() {
            return Ok(());
        }
        let continued = self.turn_started_by_a_hook();
        let asked = self.hooks_at_stop(continued, cancel).await?;
        if cancel.is_cancelled() {
            return Ok(());
        }
        match asked {
            None => Ok(()),
            Some(AtStop::End) => self.pause_goal_for(GoalStop::Hook),
            Some(AtStop::Continue(_)) if self.no_progress() => {
                let text = format!(
                    "The model went {IDLE_TURNS} turns in a row without calling a tool, so the Stop hook doesn't send it back again."
                );
                self.refuse(super::commands::Refusal::Hook, &text)?;
                self.pause_goal_for(GoalStop::NoProgress)
            }
            Some(AtStop::Continue(reason)) => self
                .record_input(reason, InputSource::Hook, InputState::Queued)
                .map(drop),
        }
    }

    /// Whether a `Stop` hook's reason is among the inputs that started the
    /// session's current turn.
    pub(super) fn turn_started_by_a_hook(&self) -> bool {
        let Some(started) = self
            .records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::TurnStarted(started) => Some(started),
                _ => None,
            })
        else {
            return false;
        };
        self.records.iter().any(|record| {
            started.inputs.contains(&record.seq)
                && matches!(&record.body, RecordBody::UserInput(input) if input.source == InputSource::Hook)
        })
    }

    /// The text of the model's last reply, for a `Stop` hook.
    fn last_reply_text(&self) -> String {
        self.records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::ModelOutput(output) => Some(super::compact::text_of(&output.content)),
                _ => None,
            })
            .unwrap_or_default()
    }
}

/// What `answer`, from a hook for `event`, did, as its record says it.
fn hook_result(event: Event, answer: &Answer) -> HookResult {
    match (event, answer) {
        (Event::PreToolUse, Answer::Block(reason)) => HookResult::Refused {
            reason: reason.clone(),
        },
        (Event::PostToolUse, Answer::Block(text) | Answer::Context(text)) => {
            HookResult::Added { text: text.clone() }
        }
        (Event::Stop, Answer::Block(reason)) => HookResult::Continued {
            reason: reason.clone(),
        },
        (_, Answer::End) => HookResult::Ended,
        (_, Answer::Nothing | Answer::Context(_)) => HookResult::Nothing,
        (_, Answer::Failed(why)) => HookResult::Failed { why: why.clone() },
    }
}
