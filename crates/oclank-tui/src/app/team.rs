//! The session's team, with teams on: a row in `/tasks` above its
//! teammates with the task list under it, where `a` applies the team's
//! checkout and `d` discards it; each teammate shows idle between turns; the
//! running line counts the team apart; and a line says when it falls quiet.

use oclank_core::frontend::Command;
use oclank_core::record::{SessionId, TaskStatus, TeamTask};

use super::background_commands::Task;
use super::{App, Picking};
use crate::picker::Picker;

/// The team, as its lead's records show it.
#[derive(Default)]
pub(super) struct TeamView {
    pub(super) tasks: Vec<TeamTask>,
    /// The teammates, in the order they started.
    pub(super) members: Vec<SessionId>,
    /// Whether its work was applied (`true`) or discarded.
    settled: Option<bool>,
    /// Set once the quiet line showed, until a teammate works again.
    quiet_shown: bool,
}

impl TeamView {
    /// How many of its tasks are done, as `3 of 5 tasks`.
    fn done(&self) -> String {
        let done = self
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .count();
        format!("{done} of {} tasks", self.tasks.len())
    }
}

impl App {
    /// The team now, a new one after the last ended.
    fn current_team(&mut self) -> &mut TeamView {
        if self
            .team
            .as_ref()
            .is_some_and(|team| team.settled.is_some())
        {
            self.team = None;
        }
        self.team.get_or_insert_default()
    }

    /// Adds the teammate `child` to the team, whose row `/tasks` shows from
    /// the first; one row shows the session's latest team.
    pub(super) fn joined(&mut self, child: SessionId) {
        self.current_team().members.push(child);
        if !self.background.contains(&Task::Team) {
            self.background.push(Task::Team);
        }
    }

    /// Takes in the team's list as it changed.
    pub(super) fn team_tasks(&mut self, tasks: &[TeamTask]) {
        tasks.clone_into(&mut self.current_team().tasks);
        self.refresh_tasks();
    }

    /// Whether `child` is a teammate.
    pub(super) fn is_teammate(&self, child: SessionId) -> bool {
        self.team
            .as_ref()
            .is_some_and(|team| team.members.contains(&child))
    }

    /// The team's teammates still there, working and idle.
    fn team_counts(&self) -> (usize, usize) {
        let Some(team) = &self.team else {
            return (0, 0);
        };
        team.members
            .iter()
            .filter_map(|child| self.agents.get(child))
            .filter(|agent| agent.ending.is_none())
            .fold((0, 0), |(working, idle), agent| {
                if agent.idle {
                    (working, idle + 1)
                } else {
                    (working + 1, idle)
                }
            })
    }

    /// The running line's part for the team, while one runs.
    pub(super) fn team_running(&self) -> Option<String> {
        let team = self.team.as_ref().filter(|team| team.settled.is_none())?;
        let (working, idle) = self.team_counts();
        (working + idle > 0)
            .then(|| format!("team: {working} working, {idle} idle · {}", team.done()))
    }

    /// Shows that the team fell quiet, once, when no teammate works and the
    /// lead's turn has ended.
    pub(super) fn team_quiet(&mut self, lead_running: bool) {
        let (working, idle) = self.team_counts();
        let Some(team) = &mut self.team else {
            return;
        };
        if working > 0 {
            team.quiet_shown = false;
            return;
        }
        if idle == 0 || lead_running || team.quiet_shown || team.settled.is_some() {
            return;
        }
        team.quiet_shown = true;
        let line = format!("team idle · {} done · /tasks to apply", team.done());
        self.transcript.notice(&[line]);
    }

    /// The team's row of `/tasks`.
    pub(super) fn team_row(&self) -> Option<String> {
        let team = self.team.as_ref()?;
        let state = match team.settled {
            Some(true) => " · applied",
            Some(false) => " · discarded",
            None => "",
        };
        Some(format!(
            "team  {} done{state}  a apply · d discard",
            team.done()
        ))
    }

    /// The row of `/tasks` for the team's task at `index`.
    pub(super) fn team_task_row(&self, index: usize) -> Option<String> {
        let task = self.team.as_ref()?.tasks.get(index)?;
        let status = match task.status {
            TaskStatus::Done => "done".to_owned(),
            TaskStatus::InProgress => "in progress".to_owned(),
            TaskStatus::Pending if task.after.is_empty() => "pending".to_owned(),
            TaskStatus::Pending => {
                let after: Vec<String> = task.after.iter().map(u32::to_string).collect();
                format!("waiting on {}", after.join(", "))
            }
        };
        let owner = task.owner.as_deref().unwrap_or_default();
        Some(format!("  {} {status}  {owner}  {}", task.id, task.text))
    }

    /// The teammate an apply or discard of the team names, while its work
    /// is still to settle.
    fn team_work(&self) -> Option<SessionId> {
        let team = self.team.as_ref().filter(|team| team.settled.is_none())?;
        team.members.first().copied()
    }

    /// Applies the team's checkout, which the engine refuses while a
    /// teammate works.
    pub(super) fn apply_team(&self) -> Option<Command> {
        self.team_work().map(Command::ApplyAgent)
    }

    /// Asks before discarding the team's checkout, which stops any teammate
    /// still working.
    pub(super) fn ask_discard_team(&mut self) {
        let Some(child) = self.team_work() else {
            return;
        };
        let choices = vec!["Yes, discard them".to_owned(), "No".to_owned()];
        self.picker = Picker::new("Discard the team's checkout and its changes?", choices, 1)
            .map(|picker| (picker, Picking::Discard(child)));
    }

    /// Notes that the team's work was applied (`true`) or discarded, when
    /// `child` is its teammate; whether it was.
    pub(super) fn team_settled(&mut self, child: SessionId, applied: bool) -> bool {
        let Some(team) = self
            .team
            .as_mut()
            .filter(|team| team.members.contains(&child))
        else {
            return false;
        };
        team.settled = Some(applied);
        true
    }
}
