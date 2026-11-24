//! The session's permissions: the mode, which `/permissions` and a prompt's
//! "yes for this session" change from the next decision on, and the rules,
//! reloaded from their files as each turn starts.

use std::sync::{Arc, PoisonError};

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::frontend::{EventKind, ListedRule, Permissions};
use crate::permissions::{BUILT_IN_RULES, Context, DOCUMENTATION_HOSTS, Decision, RuleFiles};
use crate::record::{ModeSet, PermissionMode, RecordBody};

impl Session {
    /// Switches to `mode`, recording the change. Full-auto is refused, with
    /// why, where it can't start.
    pub(super) fn set_mode(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        if mode == PermissionMode::FullAuto
            && let Some(why) = self.full_auto_refused()
        {
            return self.refuse(Refusal::Mode, &why);
        }
        self.change_mode(mode)
    }

    /// Why full-auto can't start, as the command backend says; nothing
    /// stops it where no command runs.
    fn full_auto_refused(&self) -> Option<String> {
        self.shell
            .as_ref()
            .and_then(|shell| shell.full_auto().err())
    }

    /// Records `mode` as the mode from now on, unless it already is.
    pub(super) fn change_mode(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        if mode == self.mode() {
            return Ok(());
        }
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner) = mode;
        self.append(RecordBody::Mode(ModeSet { mode }))?;
        Ok(())
    }

    /// Shows the mode and every rule with where it came from, the hosts
    /// `web_fetch` reaches without asking among them.
    pub(super) fn show_permissions(&self) {
        let built_in = BUILT_IN_RULES.iter().map(|&(decision, rule)| ListedRule {
            decision,
            rule: rule.to_owned(),
            source: None,
        });
        let documentation = ListedRule {
            decision: Decision::Allow,
            rule: format!("web_fetch from {}", DOCUMENTATION_HOSTS.join(", ")),
            source: None,
        };
        let configured = self.rules.rules().iter().map(|rule| ListedRule {
            decision: rule.decision(),
            rule: rule.to_string(),
            source: Some(rule.source().display().to_string()),
        });
        let hosts = self.rules.fetch_hosts().map(|(host, source)| ListedRule {
            decision: Decision::Allow,
            rule: format!("web_fetch from {host}"),
            source: Some(source.display().to_string()),
        });
        let permissions = Permissions {
            mode: self.mode(),
            rules: built_in
                .chain([documentation])
                .chain(configured)
                .chain(hosts)
                .collect(),
            problems: self.rules.problems().to_vec(),
        };
        self.emit(EventKind::Permissions(permissions));
    }

    /// Reads the rules files again, so a change to one applies from this
    /// turn on. The lasting answers any thread gave are taken first, so
    /// what the files say now wins over an "always" removed from them.
    pub(super) fn reload_rules(&mut self) -> Result<(), SessionError> {
        self.take_lasting()?;
        if let Some(files) = &self.rule_files {
            self.rules = Arc::new(files.load());
        }
        Ok(())
    }

    /// What a command in `shell` is decided under right now, with whether
    /// full-auto runs it `sandboxed`.
    pub(super) fn context<'a>(
        &'a self,
        workspace: &'a crate::workspace::Workspace,
        locate: &'a (dyn Fn(&str) -> Option<std::path::PathBuf> + Sync),
        shell: crate::tools::command::Shell,
        sandboxed: bool,
    ) -> Context<'a> {
        Context {
            locate,
            shell,
            sandboxed,
            mode: self.mode(),
            rules: &self.rules,
            workspace,
            project_rules: self
                .rule_files
                .as_ref()
                .map_or_else(|| std::path::Path::new(""), RuleFiles::project),
            created: &self.created,
        }
    }
}
