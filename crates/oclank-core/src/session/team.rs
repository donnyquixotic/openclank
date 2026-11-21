//! The session's team, with `teams` on: named teammates under this session
//! as their lead, in one shared checkout, with messages between them and a
//! shared task list. The state lives here behind a lock that the lead and
//! every teammate hold; their sessions all run on the lead's task, so a
//! change made in one is seen by the next poll of another. A message waits
//! in its recipient's box until its next step, or wakes it between turns.
//! The lead records the list each time it changes, so a resume finds it.

use std::fmt::Write as _;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use tokio::sync::Notify;

use super::commands::Refusal;
use super::delegate::Place;
use super::{Session, SessionError};
use crate::record::{
    ErrorClass, ErrorInfo, JsonObject, Op, RecordBody, SessionId, TaskStatus, TeamMessage,
    TeamTask, TeamTasks, ToolIntent, ToolStatus,
};
use crate::tools::{LEAD, MAX_TASKS, TeamCall, TeamTool};

/// The team, shared by its lead and teammates.
pub(super) type SharedTeam = Arc<Mutex<Team>>;

/// A session's place in a team: the team, and the name it goes by there,
/// [`LEAD`] for the lead.
#[derive(Clone)]
pub(super) struct Membership {
    pub(super) team: SharedTeam,
    pub(super) name: String,
}

/// The team's state.
#[derive(Default)]
pub(super) struct Team {
    /// Where every teammate works; `None` until the first one starts.
    pub(super) place: Option<Place>,
    pub(super) members: Vec<Member>,
    pub(super) tasks: Vec<TeamTask>,
    /// Set when the list changed since the lead last recorded it.
    tasks_changed: bool,
    /// The messages waiting for the lead, in the order sent.
    to_lead: Vec<TeamMessage>,
}

/// A teammate.
pub(super) struct Member {
    pub(super) name: String,
    pub(super) child: SessionId,
    pub(super) state: MemberState,
    /// The messages waiting for it, in the order sent.
    inbox: Vec<TeamMessage>,
    /// Notified when a message arrives.
    pub(super) wake: Arc<Notify>,
}

/// How the user ends a team: applying its checkout or discarding it, by
/// one of its teammates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TeamEnd {
    Apply(SessionId),
    Discard(SessionId),
}

/// Where a teammate stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemberState {
    Working,
    Idle,
    /// Stopped, failed or interrupted; it takes no messages.
    Gone,
}

impl Team {
    /// Locks `team`; its state is changed whole under the lock, so a holder
    /// that panicked left it valid.
    pub(super) fn lock(team: &SharedTeam) -> MutexGuard<'_, Self> {
        team.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live teammate named `name`.
    fn member(&mut self, name: &str) -> Option<&mut Member> {
        self.members
            .iter_mut()
            .find(|member| member.name == name && member.state != MemberState::Gone)
    }

    /// Adds the teammate `name`, working, on the session `child`.
    pub(super) fn join(&mut self, name: String, child: SessionId) {
        self.members.push(Member {
            name,
            child,
            state: MemberState::Working,
            inbox: Vec::new(),
            wake: Arc::default(),
        });
    }

    /// Whether `name` is taken by a live teammate or the lead.
    pub(super) fn has(&self, name: &str) -> bool {
        name == LEAD
            || self
                .members
                .iter()
                .any(|member| member.name == name && member.state != MemberState::Gone)
    }

    /// Sends `message` to `to`, waking it; `false` for no such recipient.
    pub(super) fn send(&mut self, to: &str, message: TeamMessage) -> bool {
        if to == LEAD {
            self.to_lead.push(message);
            return true;
        }
        let Some(member) = self.member(to) else {
            return false;
        };
        member.inbox.push(message);
        member.wake.notify_one();
        true
    }

    /// Takes what waits for `name`.
    fn take(&mut self, name: &str) -> Vec<TeamMessage> {
        if name == LEAD {
            return std::mem::take(&mut self.to_lead);
        }
        self.member(name)
            .map(|member| std::mem::take(&mut member.inbox))
            .unwrap_or_default()
    }

    /// Sets the teammate `name`'s state.
    pub(super) fn set_state(&mut self, name: &str, state: MemberState) {
        if let Some(member) = self.member(name) {
            member.state = state;
        }
    }

    /// Ends the teammate `name`, dropping the messages it didn't take and
    /// returning its unfinished tasks to pending; their ids.
    pub(super) fn leave(&mut self, name: &str) -> Vec<u32> {
        if let Some(member) = self.member(name) {
            member.state = MemberState::Gone;
            member.inbox.clear();
        }
        let mut returned = Vec::new();
        for task in &mut self.tasks {
            if task.status == TaskStatus::InProgress && task.owner.as_deref() == Some(name) {
                task.status = TaskStatus::Pending;
                task.owner = None;
                returned.push(task.id);
            }
        }
        self.tasks_changed |= !returned.is_empty();
        returned
    }

    /// Whether nothing is left for the lead to wait for: every teammate is
    /// idle or gone, and no message waits for anyone.
    pub(super) fn quiet(&self) -> bool {
        self.to_lead.is_empty()
            && self
                .members
                .iter()
                .all(|member| member.state != MemberState::Working && member.inbox.is_empty())
    }

    /// Whether something waits for the lead to record: a message, or a
    /// change to the list.
    pub(super) const fn news_for_lead(&self) -> bool {
        !self.to_lead.is_empty() || self.tasks_changed
    }

    /// The names a message can go to, for an error naming them.
    fn names(&self) -> String {
        let mut names = vec![LEAD];
        names.extend(
            self.members
                .iter()
                .filter(|member| member.state != MemberState::Gone)
                .map(|member| member.name.as_str()),
        );
        names.join(", ")
    }

    /// Adds the task `text`, waiting for `after`; what the caller is told.
    fn add(&mut self, text: String, after: Vec<u32>) -> Result<String, String> {
        if self.tasks.len() == MAX_TASKS {
            return Err(format!(
                "The list holds {MAX_TASKS} tasks, the most it can."
            ));
        }
        if let Some(missing) = after.iter().find(|&&id| self.task(id).is_none()) {
            return Err(format!("No task has the id {missing}."));
        }
        let id = u32::try_from(self.tasks.len() + 1).unwrap_or(u32::MAX);
        self.tasks.push(TeamTask {
            id,
            text,
            after,
            status: TaskStatus::Pending,
            owner: None,
        });
        self.tasks_changed = true;
        Ok(format!("Added task {id}."))
    }

    fn task(&self, id: u32) -> Option<&TeamTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// Changes the task `id` as `me` asks; what the caller is told, and a
    /// message for a new owner other than `me`.
    fn update(
        &mut self,
        me: &str,
        id: u32,
        status: Option<TaskStatus>,
        owner: Option<String>,
    ) -> Result<String, String> {
        if let Some(owner) = &owner
            && !self.has(owner)
        {
            return Err(format!(
                "No teammate is named {owner}; the team is {}.",
                self.names()
            ));
        }
        let index = self
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| format!("No task has the id {id}."))?;
        let task = &self.tasks[index];
        if status == Some(TaskStatus::InProgress) {
            if let Some(holder) = task.owner.as_deref()
                && holder != me
                && owner.is_none()
            {
                return Err(format!("Task {id} is {holder}'s."));
            }
            if let Some(waiting) = task.after.iter().find(|&&before| {
                self.task(before)
                    .is_some_and(|before| before.status != TaskStatus::Done)
            }) {
                return Err(format!(
                    "Task {id} waits for task {waiting}, which isn't done."
                ));
            }
        }
        let owner = owner.or_else(|| {
            (status == Some(TaskStatus::InProgress) && task.owner.is_none()).then(|| me.to_owned())
        });
        let task = &mut self.tasks[index];
        if let Some(status) = status {
            task.status = status;
        }
        let given = owner
            .filter(|owner| task.owner.as_ref() != Some(owner))
            .inspect(|owner| task.owner = Some(owner.clone()));
        let shown = shown(task);
        self.tasks_changed = true;
        if let Some(given) = given.filter(|given| given != me) {
            let text = format!("{me} gave you task {shown}");
            self.send(
                &given,
                TeamMessage {
                    from: me.to_owned(),
                    to: given.clone(),
                    idle: false,
                    text,
                },
            );
        }
        Ok(format!("Task {shown}"))
    }

    /// The list and the teammates, as `task_list` returns them.
    fn listing(&self) -> String {
        let mut text = if self.tasks.is_empty() {
            "No tasks yet.".to_owned()
        } else {
            "Tasks:".to_owned()
        };
        for task in &self.tasks {
            // Writing to a `String` cannot fail.
            write!(text, "\n{}", shown(task)).ok();
        }
        let members: Vec<String> = self
            .members
            .iter()
            .map(|member| {
                let state = match member.state {
                    MemberState::Working => "working",
                    MemberState::Idle => "idle",
                    MemberState::Gone => "stopped",
                };
                format!("{} {state}", member.name)
            })
            .collect();
        if members.is_empty() {
            text.push_str("\nNo teammates yet.");
        } else {
            write!(text, "\nTeammates: {}.", members.join(", ")).ok();
        }
        text
    }
}

/// A task as the team tools show it: `2 [in progress, ui] render the list`.
fn shown(task: &TeamTask) -> String {
    let mut state = match task.status {
        TaskStatus::Pending => "pending".to_owned(),
        TaskStatus::InProgress => "in progress".to_owned(),
        TaskStatus::Done => "done".to_owned(),
    };
    if let Some(owner) = &task.owner {
        write!(state, ", {owner}").ok();
    }
    if !task.after.is_empty() && task.status == TaskStatus::Pending {
        let after: Vec<String> = task.after.iter().map(u32::to_string).collect();
        write!(state, ", after {}", after.join(" and ")).ok();
    }
    format!("{} [{state}] {}", task.id, task.text)
}

impl Membership {
    /// The lead's place in a team of its own with no teammate yet.
    pub(super) fn lead() -> Self {
        Self {
            team: SharedTeam::default(),
            name: LEAD.to_owned(),
        }
    }
}

impl Session {
    /// Runs the team tool `tool`'s call `op` with `args`, as checked into
    /// `call`, and records it.
    pub(super) fn team_call(
        &mut self,
        op: Op,
        tool: TeamTool,
        args: JsonObject,
        call: TeamCall,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: tool.name().to_owned(),
            args,
            sandbox: None,
        }))?;
        let Some(Membership { team, name: me }) = self.team.clone() else {
            return self.not_delegated(op, "No team is on.");
        };
        let result = match call {
            TeamCall::SendMessage { to, message } => {
                let text = self.bounded(&message);
                let mut team = Team::lock(&team);
                if to == me {
                    Err("A message can't go to yourself.".to_owned())
                } else if team.send(
                    &to,
                    TeamMessage {
                        from: me,
                        to: to.clone(),
                        idle: false,
                        text,
                    },
                ) {
                    Ok(format!("Sent to {to}."))
                } else {
                    Err(format!(
                        "No teammate is named {to}; the team is {}.",
                        team.names()
                    ))
                }
            }
            TeamCall::TaskAdd { text, after } => Team::lock(&team).add(text, after),
            TeamCall::TaskUpdate { id, status, owner } => {
                Team::lock(&team).update(&me, id, status, owner)
            }
            TeamCall::TaskList => Ok(Team::lock(&team).listing()),
        };
        match result {
            Ok(text) => self.finish_call(op, ToolStatus::Ok, None, None, 0, &text),
            Err(text) => {
                let error = ErrorInfo {
                    class: ErrorClass::PreExecution,
                    message: text.clone(),
                };
                self.finish_call(op, ToolStatus::Error, None, Some(error), 0, &text)
            }
        }
    }

    /// Records the messages waiting for this session, and for the lead the
    /// list once it changed; how many messages.
    pub(super) fn receive_messages(&mut self) -> Result<usize, SessionError> {
        let Some(Membership { team, name }) = self.team.clone() else {
            return Ok(0);
        };
        let (messages, tasks) = {
            let mut team = Team::lock(&team);
            let tasks = (name == LEAD && std::mem::take(&mut team.tasks_changed))
                .then(|| team.tasks.clone());
            (team.take(&name), tasks)
        };
        if let Some(tasks) = tasks {
            self.append(RecordBody::TeamTasks(TeamTasks { tasks }))?;
        }
        let received = messages.len();
        for message in messages {
            self.append(RecordBody::TeamMessage(message))?;
        }
        Ok(received)
    }

    /// Whether the lead has something of its team's to record.
    pub(super) fn team_news(&self) -> bool {
        self.team.as_ref().is_some_and(|membership| {
            membership.name == LEAD && Team::lock(&membership.team).news_for_lead()
        })
    }

    /// Whether this session leads a team whose every running agent is an
    /// idle teammate, with no message waiting: what ends `exec`.
    pub(super) fn team_quiet(&self) -> bool {
        let Some(membership) = &self.team else {
            return false;
        };
        let team = Team::lock(&membership.team);
        team.quiet()
            && self.background.iter().all(|running| {
                team.members
                    .iter()
                    .any(|member| member.child == running.child())
            })
    }

    /// The team's list as this session last recorded it.
    fn recorded_tasks(&self) -> Vec<TeamTask> {
        self.records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::TeamTasks(listed) => Some(listed.tasks.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// What a resumed lead is told of the teammate `name`'s tasks that were
    /// in progress, which are pending again.
    pub(super) fn tasks_returned(&self, name: &str) -> String {
        let ids: Vec<String> = self
            .recorded_tasks()
            .iter()
            .filter(|task| {
                task.status == TaskStatus::InProgress && task.owner.as_deref() == Some(name)
            })
            .map(|task| task.id.to_string())
            .collect();
        if ids.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nIts unfinished tasks are pending again: {}.",
                ids.join(", ")
            )
        }
    }

    /// Takes the team back up on resume: its list as last recorded, with
    /// the tasks in progress pending again, and its checkout while it holds
    /// work not yet applied or discarded, which a new teammate joins.
    pub(super) fn resume_team(&mut self) -> Result<(), SessionError> {
        let Some(membership) = self.team.clone() else {
            return Ok(());
        };
        let mut tasks = self.recorded_tasks();
        let mut returned = false;
        for task in &mut tasks {
            if task.status == TaskStatus::InProgress {
                task.status = TaskStatus::Pending;
                task.owner = None;
                returned = true;
            }
        }
        let last = self
            .records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::Delegated(delegated) if delegated.teammate => Some(delegated.child),
                _ => None,
            });
        let place = last
            .and_then(|child| self.ended_checkout(child))
            .zip(self.files.clone())
            .and_then(|((_, checkout), files)| {
                let repository = files.workspace().git_root()?.to_owned();
                let tree = crate::workspace::worktree::Worktree::at(
                    std::path::Path::new(&checkout.path),
                    &checkout.branch,
                    &checkout.base,
                );
                self.equip(&repository, &files, tree).ok()
            });
        if returned {
            self.append(RecordBody::TeamTasks(TeamTasks {
                tasks: tasks.clone(),
            }))?;
        }
        let mut team = Team::lock(&membership.team);
        team.tasks = tasks;
        team.place = place;
        Ok(())
    }

    /// Whether `child` is a teammate of the team this session leads.
    pub(super) fn is_teammate(&self, child: SessionId) -> bool {
        self.team.as_ref().is_some_and(|membership| {
            Team::lock(&membership.team)
                .members
                .iter()
                .any(|member| member.child == child)
        })
    }

    /// Ends the team as `end` asks once no turn runs; an apply while a
    /// teammate works is refused.
    pub(super) fn end_team(&mut self, end: TeamEnd) -> Result<(), SessionError> {
        let working = self.team.as_ref().is_some_and(|membership| {
            Team::lock(&membership.team)
                .members
                .iter()
                .any(|member| member.state == MemberState::Working)
        });
        if working && matches!(end, TeamEnd::Apply(_)) {
            return self.refuse(
                Refusal::Apply,
                "A teammate is still working; apply the team's work once every teammate is idle.",
            );
        }
        self.team_end = Some(end);
        Ok(())
    }

    /// Ends the team if the user asked: every teammate ends and the
    /// commands it started stop, and only then is the checkout applied or
    /// discarded, so nothing writes there after its changes are listed.
    pub(super) async fn end_team_if_asked(&mut self) -> Result<(), SessionError> {
        let Some(end) = self.team_end.take() else {
            return Ok(());
        };
        let Some(membership) = self.team.take() else {
            return Ok(());
        };
        let members: Vec<SessionId> = Team::lock(&membership.team)
            .members
            .iter()
            .map(|member| member.child)
            .collect();
        for &child in &members {
            self.stop_agents(Some(child));
        }
        poll_fn(|cx| {
            self.poll_background(cx);
            if self
                .background
                .iter()
                .any(|running| members.contains(&running.child()))
            {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        // The list's last state is recorded with the team's.
        self.team = Some(membership);
        self.report_ended()?;
        self.team = Some(Membership::lead());
        match end {
            TeamEnd::Apply(child) => self.apply_agent(child),
            TeamEnd::Discard(child) => self.discard_agent(child),
        }
    }
}

#[cfg(test)]
mod tests;
