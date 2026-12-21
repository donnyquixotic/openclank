//! `/goal`: you set a condition, its first turn starts with it, and after
//! each turn a judge, `roles.judge` or the model the turn ended on, answers
//! whether the conversation has met it. Not met, its reason starts the
//! next turn; met or impossible, the goal ends. The goal pauses, kept for
//! your next message, when eight turns in a row call no tool, when you stop
//! a turn, when a request fails or the judge answers unclearly or can't
//! read the conversation, and when the session is opened again; while it's
//! paused, no turn starts without you. A failure only you can fix ends it.
//! Approvals and modes stay as they are.

use std::mem;

use tokio_util::sync::CancellationToken;

use super::commands::Refusal;
use super::compact::{Aside, STILL_FULL, TOO_LARGE_ALONE};
use super::{Session, SessionError};
use crate::frontend::Submission;
use crate::provider::{ContentBlock, Message, MessageRole};
use crate::record::{
    ErrorClass, Goal, GoalStop, InputSource, InputState, RecordBody, Seq, TurnEnd, Verdict,
};

/// The most characters a condition holds, as in Claude Code.
pub const MAX_CONDITION_CHARS: usize = 4000;

/// The turns in a row with no tool call after which a goal pauses and a
/// `Stop` hook no longer sends the model back, Claude Code's guard.
pub(super) const IDLE_TURNS: u32 = 8;

/// What the judge is asked, after the conversation and before the
/// condition.
const JUDGE_PROMPT: &str = "Judge whether the conversation above has met the condition below. Don't continue the work and call no tool. Reply on one line: `met`, `not met` or `impossible`, then a colon and one sentence saying why, such as `not met: two tests still fail`.";

/// Why a goal ends in `exec` when a turn needed an approval: nobody is
/// there to give it.
const NEEDS_APPROVAL: &str = "a call needed an approval, which exec can't ask for";

/// The goal being pursued.
pub(super) struct Pursuit {
    /// The record that set it, which a judge's answer must still match.
    set: Seq,
    condition: String,
    paused: bool,
}

impl Session {
    /// Sets the goal `submitted` names, replacing any before it, and
    /// records it as your message, from where it came, queued while a turn
    /// runs.
    pub(super) fn set_goal(
        &mut self,
        submitted: Submission,
        running: bool,
    ) -> Result<(), SessionError> {
        let Submission {
            text: condition,
            source,
        } = submitted;
        if condition.trim().is_empty() || condition.chars().count() > MAX_CONDITION_CHARS {
            let text =
                format!("A goal is a condition of at most {MAX_CONDITION_CHARS} characters.");
            return self.refuse(Refusal::Goal, &text);
        }
        if condition.starts_with('!') {
            let text = "A goal is a condition for the model, not a !command.";
            return self.refuse(Refusal::Goal, text);
        }
        if self.goal.is_some() {
            self.stop_goal(GoalStop::Cleared)?;
        }
        let set = self.append(RecordBody::Goal(Goal::Set {
            condition: condition.clone(),
        }))?;
        self.goal = Some(Pursuit {
            set,
            condition: condition.clone(),
            paused: false,
        });
        self.idle_turns = 0;
        let state = if running {
            InputState::Queued
        } else {
            InputState::Immediate
        };
        let text = match self.limit.as_deref() {
            Some(limit) => format!(
                "{condition}\n\nThis run stops at about ${} of spending.",
                limit.usd
            ),
            None => condition,
        };
        self.record_input(text, source, state).map(drop)
    }

    /// Clears the goal, or says there is none.
    pub(super) fn clear_goal(&mut self) -> Result<(), SessionError> {
        if self.goal.is_none() {
            return self.refuse(Refusal::Goal, "No goal is set: /goal <condition> sets one.");
        }
        self.stop_goal(GoalStop::Cleared)
    }

    /// Continues a paused goal on your message, and lets a `Stop` hook
    /// send the model back again.
    pub(super) const fn heard_you(&mut self) {
        self.idle_turns = 0;
        if let Some(goal) = &mut self.goal {
            goal.paused = false;
        }
    }

    /// After a turn that ended as `end`, with nothing waiting for it:
    /// pauses or ends the goal, or asks the judge and acts on its answer.
    pub(super) async fn pursue_goal(
        &mut self,
        end: TurnEnd,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        // At the limit, the run's end stops the goal.
        if self.goal.as_ref().is_none_or(|goal| goal.paused) || self.limit_reached() {
            return Ok(());
        }
        match end {
            TurnEnd::Completed => {}
            TurnEnd::Cancelled | TurnEnd::Interrupted => return self.stop_goal(GoalStop::Stopped),
            TurnEnd::Error => {
                let why = self
                    .turn_failure_for_you()
                    .map_or(GoalStop::Failed, |message| GoalStop::Unusable { message });
                return self.stop_goal(why);
            }
        }
        // Your message goes first; the turn an agent's report starts, or the
        // agent still running, is judged instead.
        if self.ready()? || !self.background.is_empty() {
            return Ok(());
        }
        if self.no_progress() {
            return self.stop_goal(GoalStop::NoProgress);
        }
        // As before any request: the conversation compacts when full.
        if let Some(why) = self.compact_if_full(cancel).await? {
            let message = why.to_owned();
            return self.stop_goal(GoalStop::Unusable { message });
        }
        let Some((set, condition)) = self
            .goal
            .as_ref()
            .map(|goal| (goal.set, goal.condition.clone()))
        else {
            return Ok(());
        };
        let refused_unasked = !self.can_ask() && self.last_turn_asked();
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
        let caps = self.capabilities();
        if self
            .context_needed(&caps)?
            .is_some_and(|needed| needed > u64::from(caps.max_context))
        {
            self.active = session_model;
            return self.stop_goal(GoalStop::JudgeWindow);
        }
        let asked = self.ask_aside(messages, cancel).await;
        self.active = session_model;
        let (op, answer) = asked?;
        // Cleared or replaced while the judge thought: its answer is for no
        // goal now.
        if self.goal.as_ref().is_none_or(|goal| goal.set != set) {
            return Ok(());
        }
        let text = match answer {
            Aside::Text(text) => text,
            Aside::Failed { .. } if self.limit_reached() => return Ok(()),
            Aside::Failed {
                why,
                mendable: true,
            } => return self.stop_goal(GoalStop::Unusable { message: why }),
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
            // Nobody can give the approval the turn needed, so another turn
            // would only be refused again.
            Verdict::NotMet if refused_unasked => self.stop_goal(GoalStop::Unusable {
                message: NEEDS_APPROVAL.to_owned(),
            }),
            Verdict::NotMet => {
                let reason = match self.limit.as_deref() {
                    Some(limit) => format!(
                        "{reason}\n\nSpent so far: {} of ${}.",
                        limit.spent().shown(),
                        limit.usd
                    ),
                    None => reason,
                };
                self.record_input(reason, InputSource::Goal, InputState::Immediate)
                    .map(drop)
            }
        }
    }

    /// Counts the session's turn that just completed toward the guard:
    /// one that called a tool starts it over.
    pub(super) fn count_idle_turn(&mut self) {
        self.idle_turns = if self.last_turn_called_a_tool() {
            0
        } else {
            self.idle_turns + 1
        };
    }

    /// Whether [`IDLE_TURNS`] turns in a row have called no tool.
    pub(super) const fn no_progress(&self) -> bool {
        self.idle_turns >= IDLE_TURNS
    }

    /// Pauses a goal still running, for `why`, as a `Stop` hook asks.
    pub(super) fn pause_goal_for(&mut self, why: GoalStop) -> Result<(), SessionError> {
        if self.goal.is_some() && !self.goal_paused() {
            self.stop_goal(why)?;
        }
        Ok(())
    }

    /// Whether a goal is paused, which holds the turns that start without
    /// you: a report's turn waits for your next message.
    pub(super) fn goal_paused(&self) -> bool {
        self.goal.as_ref().is_some_and(|goal| goal.paused)
    }

    /// Why the last turn failed, when only you can fix it: the endpoint
    /// refused the key or doesn't serve the model, or compaction couldn't
    /// make room.
    fn turn_failure_for_you(&self) -> Option<String> {
        self.records
            .iter()
            .rev()
            .take_while(|record| !matches!(record.body, RecordBody::TurnStarted(_)))
            .find_map(|record| match &record.body {
                RecordBody::RequestOutcome(outcome) => outcome
                    .error
                    .as_ref()
                    .filter(|error| error.class == ErrorClass::Refused)
                    .map(|error| error.message.clone()),
                RecordBody::Error(error)
                    if error.message == STILL_FULL || error.message == TOO_LARGE_ALONE =>
                {
                    Some(error.message.clone())
                }
                _ => None,
            })
    }

    /// Whether the last turn asked for an approval.
    fn last_turn_asked(&self) -> bool {
        self.records
            .iter()
            .rev()
            .take_while(|record| !matches!(record.body, RecordBody::TurnStarted(_)))
            .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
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
    pub(super) fn stop_goal(&mut self, why: GoalStop) -> Result<(), SessionError> {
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
        let mut left = None;
        for record in &self.records {
            match &record.body {
                RecordBody::Goal(Goal::Set { condition }) => {
                    left = Some((record.seq, condition.clone()));
                }
                RecordBody::Goal(Goal::Stopped { why }) if !why.pauses() => left = None,
                _ => {}
            }
        }
        let Some((set, condition)) = left else {
            return Ok(());
        };
        self.goal = Some(Pursuit {
            set,
            condition,
            paused: false,
        });
        self.stop_goal(GoalStop::Resumed)
    }
}

/// The verdict and its reason in the judge's `text`: its first line,
/// `met`, `not met` or `impossible`, then a colon and the reason. The word
/// may be in backticks, or the whole line; the reason's own backticks,
/// such as one around the file it starts with, are kept.
fn verdict_in(text: &str) -> Option<(Verdict, String)> {
    let line = text.trim().lines().next()?.trim();
    let line = line
        .strip_prefix('`')
        .and_then(|inner| inner.strip_suffix('`'))
        .filter(|inner| !inner.contains('`'))
        .unwrap_or(line);
    let (word, reason) = line.split_once(':')?;
    let verdict = match word.trim().trim_matches('`').to_ascii_lowercase().as_str() {
        "met" => Verdict::Met,
        "not met" => Verdict::NotMet,
        "impossible" => Verdict::Impossible,
        _ => return None,
    };
    let reason = reason.trim();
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
        // A reason that starts or ends with a backtick keeps it.
        assert_eq!(
            verdict_in("not met: `done.txt` does not exist"),
            Some((Verdict::NotMet, "`done.txt` does not exist".to_owned()))
        );
        assert_eq!(
            verdict_in("`Met`: `cargo test` exits 0 under `make`"),
            Some((Verdict::Met, "`cargo test` exits 0 under `make`".to_owned()))
        );
        assert_eq!(
            verdict_in("`not met: two tests fail`"),
            Some((Verdict::NotMet, "two tests fail".to_owned()))
        );
        for unclear in ["met", "maybe: soon", "not met:", "I think it's done."] {
            assert_eq!(verdict_in(unclear), None, "{unclear}");
        }
    }
}
