//! The skills and agents a session finds again at each turn's start, in
//! the folders it found them in when it started, so one written during the
//! session is offered from the next turn on.

use super::Session;
use crate::agents::{Agent, AgentModel};
use crate::frontend::EventKind;

impl Session {
    /// Finds the skills and agents again, for the prompt, `/name` and
    /// `delegate` from this turn on, and notes what was added, changed or
    /// dropped, and each file left out that wasn't before.
    pub(super) fn find_again(&mut self) {
        let Some(folders) = &self.folders else {
            return;
        };
        let (skills, agents, left_out) = folders.find(self.rules.exclusions(), &self.redactor);
        let mut notes = changes(
            "skill",
            self.skills.as_slice(),
            skills.as_slice(),
            |skill| &skill.name,
            |_| None,
        );
        notes.extend(changes(
            "agent",
            self.agents.as_slice(),
            agents.as_slice(),
            |agent| &agent.name,
            model_named,
        ));
        notes.extend(
            left_out
                .iter()
                .filter(|problem| !self.left_out.contains(problem))
                .cloned(),
        );
        (self.skills, self.agents, self.left_out) = (skills, agents, left_out);
        if !notes.is_empty() {
            let notes = notes
                .iter()
                .map(|note| self.redactor.redact(note).into_owned());
            self.emit(EventKind::Found(notes.collect()));
        }
    }
}

/// A sentence for each `kind` that `after` adds to `before`, changes or
/// drops, by `name`, naming the model `model` gives an added or changed one.
fn changes<'a, T: PartialEq>(
    kind: &str,
    before: &'a [T],
    after: &'a [T],
    name: fn(&T) -> &str,
    model: fn(&T) -> Option<&str>,
) -> Vec<String> {
    let has = |list: &'a [T], wanted: &str| list.iter().find(|found| name(found) == wanted);
    let added_or_changed = after.iter().filter_map(|now| {
        let what = match has(before, name(now)) {
            None => "added",
            Some(was) if was != now => "changed",
            Some(_) => return None,
        };
        let model = model(now).map_or_else(String::new, |model| format!(" (model: {model})"));
        Some(format!("{kind} {} {what}{model}", name(now)))
    });
    let dropped = before
        .iter()
        .filter(|was| has(after, name(was)).is_none())
        .map(|was| format!("{kind} {} dropped", name(was)));
    added_or_changed.chain(dropped).collect()
}

/// The model `agent`'s file names.
fn model_named(agent: &Agent) -> Option<&str> {
    match &agent.model {
        AgentModel::Named(model) => Some(model),
        AgentModel::Unset | AgentModel::Inherit => None,
    }
}
