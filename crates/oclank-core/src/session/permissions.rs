//! The session's permissions: the mode, which `/permissions` and a prompt's
//! "yes for this session" change from the next decision on, and the rules,
//! reloaded from their files as each turn starts.

use std::sync::Arc;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::frontend::{EventKind, ListedRule, Permissions};
use crate::permissions::{BUILT_IN_RULES, Context, RuleFiles};
use crate::record::{ConfigSource, PermissionMode, Policy};

impl Session {
    /// Switches to `mode`, recording the change. Full-auto needs the
    /// sandbox, so without one it is refused.
    pub(super) fn set_mode(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        if mode == PermissionMode::FullAuto && !self.policy.sandbox.available {
            return self.refuse(
                Refusal::Mode,
                "full-auto runs commands in the sandbox, which is not available here",
            );
        }
        self.change_mode(mode, ConfigSource::Command)
    }

    /// Records `mode` as the mode from now on, unless it already is.
    pub(super) fn change_mode(
        &mut self,
        mode: PermissionMode,
        source: ConfigSource,
    ) -> Result<(), SessionError> {
        if mode == self.policy.mode {
            return Ok(());
        }
        let policy = Policy {
            mode,
            source,
            ..self.policy.clone()
        };
        self.publish_policy(policy)
    }

    /// Shows the mode and every rule with where it came from.
    pub(super) fn show_permissions(&mut self) {
        let built_in = BUILT_IN_RULES.iter().map(|&(decision, rule)| ListedRule {
            decision,
            rule: rule.to_owned(),
            source: None,
        });
        let configured = self.rules.rules().iter().map(|rule| ListedRule {
            decision: rule.decision(),
            rule: rule.to_string(),
            source: Some(rule.source().display().to_string()),
        });
        let permissions = Permissions {
            mode: self.policy.mode,
            rules: built_in.chain(configured).collect(),
            problems: self.rules.problems().to_vec(),
        };
        self.emit(EventKind::Permissions(permissions));
    }

    /// Reads the rules files again, so a change to one applies from this
    /// turn on.
    pub(super) fn reload_rules(&mut self) {
        if let Some(files) = &self.rule_files {
            self.rules = Arc::new(files.load());
        }
    }

    /// What a command is decided under right now.
    pub(super) fn context<'a>(&'a self, workspace: &'a crate::workspace::Workspace) -> Context<'a> {
        Context {
            mode: self.policy.mode,
            rules: &self.rules,
            workspace,
            project_rules: self
                .rule_files
                .as_ref()
                .map_or_else(|| std::path::Path::new(""), RuleFiles::project),
        }
    }
}
