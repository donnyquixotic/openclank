//! The status line under the input: the model the turn runs on, the
//! permission mode, what the session has spent, how full the context is,
//! the Git branch and whether a turn is running, each taken from the
//! records and the meter as they arrive.

use std::path::PathBuf;

use oclank_core::frontend::{ContextUse, Event, EventKind};
use oclank_core::record::{Money, PermissionMode, RecordBody, Spending, Usage};
use oclank_core::tools::command::FullAuto;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::{row, screen};

/// What the status line shows.
#[derive(Debug, Default)]
pub(crate) struct Status {
    /// The session's model, as `endpoint/model`, from the header or the
    /// latest switch.
    model: Option<String>,
    /// The model the open turn runs on, which a planner can make another.
    running: Option<String>,
    mode: Option<PermissionMode>,
    /// How full-auto runs commands, as `--no-sandbox` and the network
    /// setting say.
    pub(crate) full_auto: FullAuto,
    /// The session's own, from the meter.
    spent: Spending,
    /// What the agents it delegated to spent, from their records.
    agents: Spending,
    /// How full the window was after the last request; `None` before one.
    context: Option<ContextUse>,
    /// The tokens of every request the records hold, resumed ones and the
    /// agents' included.
    used: Usage,
    requests: u64,
    /// What each model spent, the agents' included, and on how many
    /// requests, in the order first used.
    by_model: Vec<(String, Spending, u64)>,
    /// The model of the session's request in flight.
    requesting: Option<String>,
    /// The model of an agent's request in flight.
    agent_requesting: Option<String>,
    /// A turn is open.
    turn: bool,
    /// A `!command` or a compaction's summary is running outside a turn.
    working: bool,
    /// The top of the workspace's Git working tree; `None` outside Git.
    pub(crate) git_root: Option<PathBuf>,
    /// As `HEAD` named it when the session opened, or when the last turn or
    /// `!command` ended, which may have switched it.
    branch: Option<String>,
}

impl Status {
    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::Meter(cost) => self.spent = *cost,
            EventKind::Context(context) => self.context = Some(*context),
            EventKind::Record(appended) => self.record(&appended.record.body),
            EventKind::TextDelta { .. }
            | EventKind::ReasoningDelta { .. }
            | EventKind::Change { .. }
            | EventKind::Permissions(_)
            | EventKind::UndoAsks { .. }
            | EventKind::Diff(_) => {}
        }
    }

    /// Takes in one record.
    pub(crate) fn record(&mut self, body: &RecordBody) {
        match body {
            RecordBody::Header(header) => self.model = Some(header.model.to_string()),
            RecordBody::Model(set) => self.model = Some(set.model.to_string()),
            RecordBody::Mode(set) => self.mode = Some(set.mode),
            RecordBody::RequestOutcome(outcome) => {
                self.used = self.used.saturating_add(outcome.usage);
                self.requests = self.requests.saturating_add(1);
                let model = self.requesting.clone();
                self.count(model, outcome.cost_usd);
            }
            RecordBody::TurnStarted(started) => {
                self.turn = true;
                self.running = Some(started.model.to_string());
            }
            RecordBody::TurnFinished(_) => {
                self.turn = false;
                self.running = None;
                self.read_branch();
            }
            // Outside a turn, a request is a compaction's summary, which a
            // cancel stops as it stops a turn.
            RecordBody::CommandStarted(_) => self.working = true,
            RecordBody::RequestStarted(started) => {
                self.requesting = Some(format!("{}/{}", started.endpoint, started.model));
                if !self.turn {
                    self.working = true;
                }
            }
            RecordBody::Compacted(_) => {
                self.working = false;
                self.context = None;
            }
            // A compaction that did not happen ends with its own error.
            RecordBody::Error(error) if error.class == "compact" => self.working = false,
            RecordBody::CommandRan(_) => {
                self.working = false;
                self.read_branch();
            }
            // Nothing that was running when the session ended runs again.
            RecordBody::Shutdown(_) | RecordBody::Resumed => {
                self.turn = false;
                self.running = None;
                self.working = false;
            }
            RecordBody::Repair(_)
            | RecordBody::Error(_)
            | RecordBody::UserInput(_)
            | RecordBody::InputReturned(_)
            | RecordBody::SkillLoaded(_)
            | RecordBody::FileAttached(_)
            | RecordBody::ImageAttached(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ToolCall(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ToolOutcome(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
            | RecordBody::Delegated(_)
            | RecordBody::AgentReport(_)
            | RecordBody::ChildOf(_) => {}
        }
    }

    /// Takes in one record of a delegated agent's session, whose requests
    /// count with the session's and whose mode is the session's.
    pub(crate) fn agent_record(&mut self, body: &RecordBody) {
        match body {
            RecordBody::RequestStarted(started) => {
                self.agent_requesting = Some(format!("{}/{}", started.endpoint, started.model));
            }
            RecordBody::RequestOutcome(outcome) => {
                self.used = self.used.saturating_add(outcome.usage);
                self.requests = self.requests.saturating_add(1);
                self.agents = self
                    .agents
                    .checked_add(outcome.cost_usd)
                    .unwrap_or(self.agents);
                let model = self.agent_requesting.clone();
                self.count(model, outcome.cost_usd);
            }
            RecordBody::Mode(set) => self.mode = Some(set.mode),
            _ => {}
        }
    }

    /// Counts one request of `model` that cost `cost`.
    fn count(&mut self, model: Option<String>, cost: Option<Money>) {
        let Some(model) = model else { return };
        if let Some((_, spent, requests)) =
            self.by_model.iter_mut().find(|(held, ..)| *held == model)
        {
            *spent = spent.checked_add(cost).unwrap_or(*spent);
            *requests = requests.saturating_add(1);
        } else {
            let spent = Spending::default().checked_add(cost).unwrap_or_default();
            self.by_model.push((model, spent, 1));
        }
    }

    /// What the session and its agents spent.
    fn total(&self) -> Spending {
        Spending {
            usd: self
                .spent
                .usd
                .checked_add(self.agents.usd)
                .unwrap_or(self.spent.usd),
            unpriced: self.spent.unpriced || self.agents.unpriced,
        }
    }

    /// Reads the branch again from the working tree's `HEAD`.
    pub(crate) fn read_branch(&mut self) {
        self.branch = self
            .git_root
            .as_deref()
            .and_then(oclank_core::workspace::branch);
    }

    /// Whether a turn is running.
    #[must_use]
    pub(crate) const fn working(&self) -> bool {
        self.turn || self.working
    }

    /// The line at `width`, cut to the start of it that fits.
    #[must_use]
    pub(crate) fn line(&self, width: u16) -> Line<'static> {
        let spent = spent(self.total());
        let context = self.context.map(context);
        let mut parts = Vec::new();
        if let Some(model) = self.running.as_ref().or(self.model.as_ref()) {
            parts.push(model.as_str());
        }
        let mode = self.mode.map(|mode| match (mode, self.full_auto) {
            (PermissionMode::FullAuto, FullAuto::Unsandboxed) => NO_SANDBOX,
            (PermissionMode::FullAuto, FullAuto::SandboxedWithNetwork) => NETWORK,
            _ => mode_name(mode),
        });
        let warned = mode.filter(|&mode| mode == NO_SANDBOX);
        parts.extend(mode);
        parts.push(&spent);
        if let Some(context) = &context {
            parts.push(context);
        }
        if let Some(branch) = &self.branch {
            parts.push(branch);
        }
        if self.working() {
            parts.push("working, Esc to stop");
        }
        // Fitted as ratatui will draw it, which drops what it cannot show
        // and would skip a grapheme wider than the line.
        let text = row::sanitize(&parts.join(" · ")).into_owned();
        let fitting = screen::fitting_prefix(&text, width);
        let dim =
            |text: &str| Span::styled(text.to_owned(), Style::new().add_modifier(Modifier::DIM));
        match warned.and_then(|label| Some((fitting.find(label)?, label.len()))) {
            Some((at, len)) => Line::from(vec![
                dim(&fitting[..at]),
                Span::styled(
                    fitting[at..at + len].to_owned(),
                    Style::new().fg(Color::Yellow),
                ),
                dim(&fitting[at + len..]),
            ]),
            None => Line::from(dim(fitting)),
        }
    }
}

/// The status line's mode when full-auto runs commands without the sandbox.
const NO_SANDBOX: &str = "full-auto (no sandbox)";

/// The status line's mode when full-auto's sandbox has your network.
const NETWORK: &str = "full-auto (network)";

/// The command-line spelling of each mode, as the status line and notices show it.
pub(crate) const fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::Ask => "ask",
        PermissionMode::AutoEdit => "auto-edit",
        PermissionMode::FullAuto => "full-auto",
    }
}

impl Status {
    /// The session model, as `endpoint/model`, once the records name it;
    /// not a planner's, which only the line shows.
    pub(crate) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// What `/cost` shows: the amount spent, by model when there were
    /// several, then the tokens and requests behind it.
    pub(crate) fn cost(&self) -> Vec<String> {
        let Usage {
            input,
            output,
            cache_read,
            cache_write,
        } = self.used;
        let mut lines = vec![format!("spent this session: {}", spent(self.total()))];
        if self.by_model.len() > 1 {
            let amounts: Vec<String> = self
                .by_model
                .iter()
                .map(|(_, cost, _)| spent(*cost))
                .collect();
            let model_width = self
                .by_model
                .iter()
                .map(|(model, ..)| model.len())
                .max()
                .unwrap_or(0);
            let amount_width = amounts.iter().map(String::len).max().unwrap_or(0);
            let rows = self.by_model.iter().zip(&amounts);
            lines.extend(rows.map(|((model, _, requests), amount)| {
                let noun = if *requests == 1 {
                    "request"
                } else {
                    "requests"
                };
                format!("  {model:<model_width$}  {amount:<amount_width$}  {requests} {noun}")
            }));
        }
        lines.push(format!(
            "tokens: {input} input, {output} output, {cache_read} read from cache, {cache_write} written to cache"
        ));
        lines.push(format!("requests: {}", self.requests));
        lines
    }
}

/// How full the window is, in whole percent, rounded up so that a little
/// use never reads as none.
fn context(context: ContextUse) -> String {
    let window = u64::from(context.window).max(1);
    let percent = context.tokens.saturating_mul(100).div_ceil(window);
    format!("{percent}% of context")
}

/// The amount spent, and whether some of it has no price.
pub(crate) fn spent(spent: Spending) -> String {
    match spent {
        Spending {
            unpriced: false,
            usd,
        } => format!("${usd}"),
        Spending {
            unpriced: true,
            usd,
        } if usd == Money::ZERO => "price unknown".to_owned(),
        Spending {
            unpriced: true,
            usd,
        } => format!("${usd} + price unknown"),
    }
}

#[cfg(test)]
mod tests;
