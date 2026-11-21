//! The delegated agents' events. An agent's requests count with the
//! session's, its mode is the session's, its approvals open as the
//! session's do and its errors show, each naming it, and the rest shows
//! only as progress under its `delegate` call: what it did last, how many
//! requests it made and what it spent.

use std::collections::HashMap;

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{Delegated, Op, RecordBody, Spending, ToolIntent};
use oclank_core::tools::WebFetchArgs;
use serde_json::Value;

use super::{App, kind};
use crate::prompt::Prompt;
use crate::status;

/// A delegated agent, as its session's records show it so far.
pub(super) struct Agent {
    name: String,
    /// The `delegate` call it runs for.
    call: Op,
    /// Its model requests so far.
    steps: u32,
    spent: Spending,
    /// What its last call does.
    latest: Option<String>,
    /// The tool each of its calls names, which decides a prompt's kind.
    tools: HashMap<Op, String>,
}

impl Agent {
    /// What the `delegate` call shows of it.
    fn progress(&self) -> String {
        let steps = match self.steps {
            1 => "1 step".to_owned(),
            steps => format!("{steps} steps"),
        };
        self.latest
            .iter()
            .cloned()
            .chain([steps, status::spent(self.spent)])
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

impl App {
    /// Remembers the agent a `delegate` call started.
    pub(super) fn delegated(&mut self, delegated: &Delegated) {
        self.agents.insert(
            delegated.child,
            Agent {
                name: delegated.agent.clone(),
                call: delegated.op,
                steps: 0,
                spent: Spending::default(),
                latest: None,
                tools: HashMap::new(),
            },
        );
    }

    /// Takes in `event` when it is a delegated agent's, and says whether
    /// it was.
    pub(super) fn agent_event(&mut self, event: &Event) -> bool {
        let Some(agent) = self.agents.get_mut(&event.session) else {
            return false;
        };
        // Its text, meter and allowed changes aren't shown.
        let EventKind::Record(appended) = &event.kind else {
            return true;
        };
        let body = &appended.record.body;
        self.status.agent_record(body);
        match body {
            RecordBody::RequestStarted(started) if started.attempt == 1 => agent.steps += 1,
            RecordBody::RequestOutcome(outcome) => {
                agent.spent = agent
                    .spent
                    .checked_add(outcome.cost_usd)
                    .unwrap_or(agent.spent);
            }
            RecordBody::ToolCall(call) => {
                agent.tools.insert(call.op, call.tool.clone());
            }
            RecordBody::ToolIntent(intent) => agent.latest = Some(step(intent)),
            RecordBody::Error(error) => {
                self.transcript
                    .agent_error(&format!("{}: {}", agent.name, error.message));
            }
            RecordBody::ApprovalRequested(requested) => {
                let tool = agent.tools.get(&requested.op).map(String::as_str);
                let kind = kind(
                    requested,
                    tool == Some("shell"),
                    tool == Some(WebFetchArgs::NAME),
                    tool.is_some_and(|tool| tool.starts_with(oclank_core::tools::mcp::PREFIX)),
                );
                self.prompt = Some(
                    Prompt::new(requested.op, kind).asked_by(event.session, agent.name.clone()),
                );
                self.transcript.agent_change(&requested.display);
            }
            RecordBody::ApprovalAnswered(answered)
                if self.prompt.as_ref().is_some_and(|prompt| {
                    prompt.agent_session() == Some(event.session) && prompt.op() == answered.op
                }) =>
            {
                self.prompt = None;
            }
            _ => {}
        }
        let progress = agent.progress();
        let call = agent.call;
        self.transcript.delegation_progress(call, progress);
        true
    }
}

/// What a call does, in a line: a command as written, and otherwise the
/// tool and what it works on.
fn step(intent: &ToolIntent) -> String {
    let arg = |key| intent.args.get(key).and_then(Value::as_str);
    let line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    if let Some(command) = arg("command") {
        return line(command);
    }
    match ["path", "pattern", "url"].into_iter().find_map(arg) {
        Some(what) => format!("{} {}", intent.tool, line(what)),
        None => intent.tool.clone(),
    }
}
