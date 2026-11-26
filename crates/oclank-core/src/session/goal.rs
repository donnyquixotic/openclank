//! `/goal`: you set a condition, its first turn starts with it, and after
//! each turn a judge, the session's model or `roles.judge`, answers
//! whether the conversation has met it. Not met, its reason starts the
//! next turn; met or impossible, the goal ends. The goal pauses, kept for
//! your next message, when `goal_budget` is spent, when eight turns in a row
//! call no tool, when you stop a turn, when a request fails or the judge
//! answers unclearly, and when the session is opened again. A failure
//! only you can fix ends it. Approvals and modes stay as they are.

use std::mem;

use tokio_util::sync::CancellationToken;

use super::commands::Refusal;
use super::compact::Aside;
use super::{Session, SessionError};
use crate::provider::{ContentBlock, Message, MessageRole};
use crate::record::{
    ErrorClass, Goal, GoalStop, InputSource, InputState, Money, RecordBody, TurnEnd, Verdict,
};

/// The most characters a condition holds, as in Claude Code.
pub const MAX_CONDITION_CHARS: usize = 4000;

/// The turns in a row with no tool call after which a goal pauses, Claude
/// Code's guard.
const IDLE_TURNS: u32 = 8;

/// What the judge is asked, after the conversation and before the
/// condition.
const JUDGE_PROMPT: &str = "Judge whether the conversation above has met the condition below. Don't continue the work and call no tool. Reply on one line: `met`, `not met` or `impossible`, then a colon and one sentence saying why, such as `not met: two tests still fail`.";

/// The goal being pursued.
pub(super) struct Pursuit {
    condition: String,
    /// What the session had spent when the goal was set or you last
    /// wrote, from which `goal_budget` counts.
    since: Money,
    /// The turns in a row that called no tool.
    idle: u32,
    paused: bool,
}

impl Session {
    /// Sets `condition` as the goal, replacing any before it, and records
    /// it as your message, queued while a turn runs.
    pub(super) fn set_goal(
        &mut self,
        condition: String,
        running: bool,
    ) -> Result<(), SessionError> {
        if condition.trim().is_empty() || condition.chars().count() > MAX_CONDITION_CHARS {
            let text =
                format!("A goal is a condition of at most {MAX_CONDITION_CHARS} characters.");
            return self.refuse(Refusal::Goal, &text);
        }
        if self.goal.is_some() {
            self.stop_goal(GoalStop::Cleared)?;
        }
        self.append(RecordBody::Goal(Goal::Set {
            condition: condition.clone(),
        }))?;
        self.goal = Some(Pursuit {
            condition: condition.clone(),
            since: self.fold()?.spent.usd,
            idle: 0,
            paused: false,
        });
        let state = if running {
            InputState::Queued
        } else {
            InputState::Immediate
        };
        self.record_input(condition, InputSource::Tui, state)
            .map(drop)
    }

    /// Clears the goal, or says there is none.
    pub(super) fn clear_goal(&mut self) -> Result<(), SessionError> {
        if self.goal.is_none() {
            return self.refuse(Refusal::Goal, "No goal is set: /goal <condition> sets one.");
        }
        self.stop_goal(GoalStop::Cleared)
    }

    /// Continues a paused goal on your message, with its allowance counted
    /// from now.
    pub(super) fn heard_you(&mut self) -> Result<(), SessionError> {
        let spent = self.fold()?.spent.usd;
        if let Some(goal) = &mut self.goal {
            goal.paused = false;
            goal.idle = 0;
            goal.since = spent;
        }
        Ok(())
    }

    /// After a turn that ended as `end`, with nothing waiting for it:
    /// pauses or ends the goal, or asks the judge and acts on its answer.
    pub(super) async fn pursue_goal(
        &mut self,
        end: TurnEnd,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        if self.goal.as_ref().is_none_or(|goal| goal.paused) {
            return Ok(());
        }
        match end {
            TurnEnd::Completed => {}
            TurnEnd::Cancelled | TurnEnd::Interrupted => return self.stop_goal(GoalStop::Stopped),
            TurnEnd::Error => {
                let why = self
                    .last_request_error()
                    .map_or(GoalStop::Failed, |message| GoalStop::Unusable { message });
                return self.stop_goal(why);
            }
        }
        // The turn an agent's report starts is judged instead.
        if !self.background.is_empty() {
            return Ok(());
        }
        if let Some(stop) = self.held()? {
            return self.stop_goal(stop);
        }
        let Some(condition) = self.goal.as_ref().map(|goal| goal.condition.clone()) else {
            return Ok(());
        };
        let mut messages = self.fold()?.messages;
        messages.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: format!("{JUDGE_PROMPT}\n\nCondition: {condition}"),
            }],
        });
        let judge = self
            .roles
            .judge
            .clone()
            .unwrap_or_else(|| self.active.clone());
        let session_model = mem::replace(&mut self.active, judge);
        let asked = self.ask_aside(messages, cancel).await;
        self.active = session_model;
        let (op, answer) = asked?;
        let text = match answer {
            Aside::Text(text) => text,
            Aside::Failed {
                why,
                mendable: true,
            } => {
                return self.stop_goal(GoalStop::Unusable { message: why });
            }
            Aside::Failed { .. } => return self.stop_goal(GoalStop::Failed),
        };
        let Some((verdict, reason)) = verdict_in(&text) else {
            return self.stop_goal(GoalStop::Unclear);
        };
        self.append(RecordBody::Goal(Goal::Verdict {
            op,
            verdict,
            reason: reason.clone(),
        }))?;
        match verdict {
            Verdict::Met => self.stop_goal(GoalStop::Met),
            Verdict::Impossible => self.stop_goal(GoalStop::Impossible),
            Verdict::NotMet => self
                .record_input(reason, InputSource::Goal, InputState::Immediate)
                .map(drop),
        }
    }

    /// Why the goal holds before the judge is asked: its allowance spent, or
    /// too many turns in a row without a tool call.
    fn held(&mut self) -> Result<Option<GoalStop>, SessionError> {
        let called = self.last_turn_called_a_tool();
        let spent = self.fold()?.spent.usd;
        let budget = self.goal_budget;
        let Some(goal) = &mut self.goal else {
            return Ok(None);
        };
        goal.idle = if called { 0 } else { goal.idle + 1 };
        if goal.idle >= IDLE_TURNS {
            return Ok(Some(GoalStop::NoProgress));
        }
        let spent_all = budget
            .and_then(|budget| goal.since.checked_add(budget))
            .is_some_and(|limit| spent >= limit);
        Ok(spent_all.then_some(GoalStop::Allowance))
    }

    /// The last request's error, when it was one only you can fix: a
    /// refused key, or a model that isn't there.
    fn last_request_error(&self) -> Option<String> {
        self.records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::RequestOutcome(outcome) => outcome
                    .error
                    .as_ref()
                    .filter(|error| {
                        matches!(error.class, ErrorClass::Final | ErrorClass::Unsupported)
                    })
                    .map(|error| error.message.clone()),
                _ => None,
            })
    }

    /// Whether the last turn called a tool.
    fn last_turn_called_a_tool(&self) -> bool {
        self.records
            .iter()
            .rev()
            .take_while(|record| !matches!(record.body, RecordBody::TurnStarted(_)))
            .any(|record| matches!(record.body, RecordBody::ToolCall(_)))
    }

    /// Records why the goal stopped; a pause keeps it for your next
    /// message, anything else ends it.
    fn stop_goal(&mut self, why: GoalStop) -> Result<(), SessionError> {
        let pauses = why.pauses();
        self.append(RecordBody::Goal(Goal::Stopped { why }))?;
        if pauses {
            if let Some(goal) = &mut self.goal {
                goal.paused = true;
            }
        } else {
            self.goal = None;
        }
        Ok(())
    }

    /// Restores the goal the records leave set, paused, as a resume finds
    /// it: nothing starts until your next message.
    pub(super) fn resume_goal(&mut self) -> Result<(), SessionError> {
        let mut condition = None;
        for record in &self.records {
            match &record.body {
                RecordBody::Goal(Goal::Set { condition: set }) => condition = Some(set.clone()),
                RecordBody::Goal(Goal::Stopped { why }) if !why.pauses() => condition = None,
                _ => {}
            }
        }
        let Some(condition) = condition else {
            return Ok(());
        };
        self.goal = Some(Pursuit {
            condition,
            since: self.fold()?.spent.usd,
            idle: 0,
            paused: false,
        });
        self.stop_goal(GoalStop::Resumed)
    }
}

/// The verdict and its reason in the judge's `text`: its first line,
/// `met`, `not met` or `impossible`, then a colon and the reason.
fn verdict_in(text: &str) -> Option<(Verdict, String)> {
    let (word, reason) = text.trim().lines().next()?.split_once(':')?;
    let verdict = match word.trim().trim_matches('`').to_ascii_lowercase().as_str() {
        "met" => Verdict::Met,
        "not met" => Verdict::NotMet,
        "impossible" => Verdict::Impossible,
        _ => return None,
    };
    let reason = reason.trim().trim_matches('`').trim();
    (!reason.is_empty()).then(|| (verdict, reason.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_is_its_word_then_a_colon_and_a_reason() {
        assert_eq!(
            verdict_in("not met: two tests still fail\n\nMore."),
            Some((Verdict::NotMet, "two tests still fail".to_owned()))
        );
        assert_eq!(
            verdict_in("`Met`: cargo test exits 0"),
            Some((Verdict::Met, "cargo test exits 0".to_owned()))
        );
        assert_eq!(
            verdict_in("impossible: the API was removed"),
            Some((Verdict::Impossible, "the API was removed".to_owned()))
        );
        for unclear in ["met", "maybe: soon", "not met:", "I think it's done."] {
            assert_eq!(verdict_in(unclear), None, "{unclear}");
        }
    }
}
