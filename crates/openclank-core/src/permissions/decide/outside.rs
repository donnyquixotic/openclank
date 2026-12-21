//! A call that asks to leave the sandbox: decided as in ask mode, except
//! that only your allow rules let it out unasked, with the built-in
//! read-only parts ask mode runs unasked riding beside them.

use super::{
    Context, Decision, GIT_RUNS, MAX_ALWAYS_RULES, PermissionMode, Verdict, asks, decide, read,
};
use crate::permissions::command::{CommandLine, Part};
use crate::permissions::rules::Rule;

/// The programs that change the folder later parts run in, as bash and
/// PowerShell name them.
const DIRECTORY_CHANGES: [&str; 6] = [
    "cd",
    "pushd",
    "popd",
    "set-location",
    "push-location",
    "pop-location",
];

/// Why a call that runs nothing asks to leave the sandbox.
const RUNS_NOTHING: &str = "The model asked to leave the sandbox with a command that runs nothing; only commands your allow rules cover leave it without asking.";

/// Decides `command` for a call that asks to leave the sandbox: as in ask
/// mode, except that it runs without asking only when your allow rules
/// cover it. A part ask mode runs unasked as a built-in read-only command
/// is covered beside a part your rule covers, unless the workspace steers
/// it. Nothing is covered alone: not such a part, a version check or a
/// line with no command, since a sandboxed command could have replaced the
/// program or shell they start. "Always" saves no rule for a change of
/// directory here.
#[must_use]
pub fn decide_outside_sandbox(command: &str, context: &Context<'_>) -> Verdict {
    let asked = Context {
        mode: PermissionMode::Ask,
        ..*context
    };
    let verdict = decide(command, &asked);
    let Some(line) = read(command, context.shell) else {
        return verdict;
    };
    if verdict.decision != Decision::Deny && line.all().any(|part| context.runs_by_git(part)) {
        return asks(GIT_RUNS);
    }
    // Ask mode asks for any nested part, so a line it allows has none.
    let uncovered = context.uncovered(&line);
    let mut verdict = if verdict.decision == Decision::Allow
        && (!uncovered.is_empty() || line.parts().is_empty())
    {
        context.leaving(&uncovered)
    } else {
        verdict
    };
    // Saved, such a rule would let your rule's command leave the sandbox
    // in a folder a sandboxed command could have filled.
    let moves: Vec<Rule> = line
        .parts()
        .iter()
        .filter(|part| context.moves(part))
        .filter_map(|part| context.always_rule(part))
        .collect();
    verdict.always.retain(|rule| !moves.contains(rule));
    verdict
}

impl Context<'_> {
    /// Whether `part` changes the folder later parts run in.
    fn moves(&self, part: &Part) -> bool {
        DIRECTORY_CHANGES.contains(&self.basename(part.program()))
    }

    /// Whether the workspace steers what `part` does, so it never rides
    /// out of the sandbox beside your rule's command. A change of directory
    /// is steered: your rule's command would run where a sandboxed command
    /// could have put a repository's hooks. So is `git`, which runs what a
    /// repository's configuration names, hooks, the file monitor, a pager
    /// and filters among them, and a sandboxed command can make a
    /// repository where the workspace has none. A program added to the
    /// read-only lists that takes settings or a program to run from the
    /// folder it runs in belongs here too.
    fn steered(&self, part: &Part) -> bool {
        self.moves(part) || self.basename(part.program()) == "git"
    }

    /// The top-level parts of `line` no allow rule of yours covers outside
    /// the sandbox. A built-in read-only part the workspace doesn't steer
    /// rides with a part your rule covers.
    fn uncovered<'l>(&self, line: &'l CommandLine) -> Vec<&'l Part> {
        let yours = |part: &Part| self.matching(Decision::Allow, part).is_some();
        let any_yours = line.parts().iter().any(yours);
        let changes_directory = line.parts().iter().any(|part| self.changes_directory(part));
        let rides =
            |part: &Part| any_yours && !self.steered(part) && self.reads(part, changes_directory);
        line.parts()
            .iter()
            .filter(|part| !yours(part) && !rides(part))
            .collect()
    }

    /// The question for a call leaving the sandbox that ask mode would run,
    /// naming the `uncovered` parts, with "always" for them.
    fn leaving(&self, uncovered: &[&Part]) -> Verdict {
        if uncovered.is_empty() {
            return asks(RUNS_NOTHING);
        }
        let named: Vec<String> = uncovered
            .iter()
            .map(|part| format!("`{}`", part.written()))
            .collect();
        let has = if uncovered.len() > 1 { "have" } else { "has" };
        let mut always = Vec::new();
        let rules: Option<Vec<Rule>> = uncovered
            .iter()
            .map(|part| self.always_rule(part))
            .collect();
        for rule in rules.into_iter().flatten() {
            if !always.contains(&rule) {
                always.push(rule);
            }
        }
        if always.len() > MAX_ALWAYS_RULES {
            always.clear();
        }
        Verdict {
            decision: Decision::Ask,
            reason: format!(
                "The model asked to leave the sandbox. {} {has} no allow rule of yours; only those leave it without asking. /permissions lists them.",
                named.join(" and ")
            ),
            always,
        }
    }
}
