//! The session's permissions: the mode, which `/permissions` and a prompt's
//! "yes for this session" change from the next decision on, and the rules,
//! reloaded from their files as each turn starts.

use std::sync::Arc;

use super::{Session, SessionError};
use crate::frontend::{EventKind, ListedRule, Permissions};
use crate::permissions::{
    Autonomy, BUILT_IN_RULES, Context, DOCUMENTATION_HOSTS, Decision, Rule, RuleFiles,
    always_denied, disallow_in,
};
use crate::record::{ModeSet, PermissionMode, RecordBody, Refusal};
use crate::tools::command::{AutoRuns, Shell};

/// Why `/permissions add` refuses a wildcard or quotes.
const NO_WILDCARD: &str = "Not a rule: a rule is a command prefix and needs no wildcard or quotes; `cargo` covers `cargo build`.";

/// What a note says of a rules file that broke during the session.
const STILL_APPLY: &str = "The rules and exclusions read before it broke still apply; your next message after a fix reads it again.";

/// The docs' page that lists the hosts `web_fetch` reaches without asking.
const DOCUMENTATION_HOSTS_PAGE: &str = "https://openclank.ai/docs/tools";

impl Session {
    /// Leaves planning and switches to `mode`, recording the change. Auto
    /// mode is refused, with why, where it can't start.
    pub(super) fn set_mode(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        self.planning.leave();
        if mode == PermissionMode::Auto
            && let Some(why) = self.auto_refused()
        {
            return self.refuse(Refusal::Mode, &why);
        }
        self.change_mode(mode)
    }

    /// Switches to auto with the sandbox off, recording the switch even in
    /// auto already, so the interface shows it; refused, with why, where
    /// auto can't start.
    pub(super) fn set_auto_without_sandbox(&mut self) -> Result<(), SessionError> {
        if let Some(Err(why)) = self.shell.as_ref().map(|shell| shell.drop_sandbox()) {
            return self.refuse(Refusal::Mode, &why);
        }
        self.emit(EventKind::AutoRuns(AutoRuns::Unsandboxed));
        self.mode = PermissionMode::Auto;
        self.append(RecordBody::Mode(ModeSet { mode: self.mode }))?;
        Ok(())
    }

    /// Turns the sandbox back on if it's off, then switches to `mode` as
    /// [`Session::set_mode`] does. Where the sandbox can't start it stays
    /// off, so auto is refused, with why.
    pub(super) fn set_mode_in_sandbox(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        let shell = self.shell.as_ref();
        match shell.map_or_else(|| Ok(AutoRuns::default()), |shell| shell.restore_sandbox()) {
            Ok(runs) => self.emit(EventKind::AutoRuns(runs)),
            Err(why) if mode == PermissionMode::Auto => {
                self.planning.leave();
                return self.refuse(Refusal::Mode, &why);
            }
            Err(_) => {}
        }
        self.set_mode(mode)
    }

    /// Why auto can't start, as the command backend says; nothing
    /// stops it where no command runs.
    fn auto_refused(&self) -> Option<String> {
        self.shell.as_ref().and_then(|shell| shell.auto().err())
    }

    /// Records `mode` as the mode from now on, unless it already is.
    pub(super) fn change_mode(&mut self, mode: PermissionMode) -> Result<(), SessionError> {
        if mode == self.mode() {
            return Ok(());
        }
        self.mode = mode;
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
            rule: format!(
                "web_fetch from {} documentation hosts, listed at {DOCUMENTATION_HOSTS_PAGE}",
                DOCUMENTATION_HOSTS.len()
            ),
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
            switches: self
                .rule_files
                .as_ref()
                .and_then(RuleFiles::global)
                .map(|global| {
                    Autonomy::ALL
                        .iter()
                        .map(|&switch| (switch, self.rules.switched_on(switch, global)))
                        .collect()
                })
                .unwrap_or_default(),
        };
        self.emit(EventKind::Permissions(permissions));
    }

    /// Turns `switch` on or off in your global `rules.toml`, reads the rules
    /// again and shows them; a failure to change the file is refused, with
    /// why.
    pub(super) fn set_autonomy(&mut self, switch: Autonomy, on: bool) -> Result<(), SessionError> {
        let changed = self
            .rule_files
            .as_ref()
            .map(|files| files.switch(switch, on));
        if let Some(Err(error)) = changed {
            return self.refuse(
                Refusal::Rules,
                &format!("The switch was not changed: {error}"),
            );
        }
        self.reload_rules()?;
        self.show_permissions();
        Ok(())
    }

    /// Adds the allow rule `text` to the project's rules file, or with `add`
    /// false takes it out of that file and your global `rules.toml`; then
    /// reads the rules again and shows them. Text that isn't a rule, one to
    /// add that you have or a deny always refuses, one to remove that
    /// neither file holds and a failure to change a file are refused, with
    /// why.
    pub(super) fn change_allow_rule(&mut self, text: &str, add: bool) -> Result<(), SessionError> {
        let shell = self
            .shell
            .as_ref()
            .map_or(Shell::Bash, |shell| shell.shell());
        let changed = self
            .rule_files
            .as_ref()
            .map(|files| edit_allow_rule(files, text, add, shell));
        // A removal can change one file before failing on the next.
        self.reload_rules()?;
        if let Some(Err(why)) = changed {
            return self.refuse(Refusal::Rules, &why);
        }
        self.show_permissions();
        Ok(())
    }

    /// Reads the rules files again, so a change to one applies from this
    /// turn on. The lasting answers any thread gave are taken first, so
    /// what the files say now wins over an "always" removed from them. A
    /// file that broke keeps what was last read from it, and a note says so,
    /// once for each problem.
    pub(super) fn reload_rules(&mut self) -> Result<(), SessionError> {
        self.take_lasting()?;
        let Some(files) = &self.rule_files else {
            return Ok(());
        };
        let rules = files.reload(&self.rules);
        let notes: Vec<String> = rules
            .problems()
            .iter()
            .filter(|problem| !self.rules.problems().contains(problem))
            .map(|problem| {
                self.redactor
                    .redact(&format!("{problem}. {STILL_APPLY}"))
                    .into_owned()
            })
            .collect();
        self.rules = Arc::new(rules);
        if !notes.is_empty() {
            self.emit(EventKind::Found(notes));
        }
        Ok(())
    }

    /// What a command in `shell` is decided under right now.
    pub(super) fn context<'a>(
        &'a self,
        workspace: &'a crate::workspace::Workspace,
        locate: &'a (dyn Fn(&str) -> Option<std::path::PathBuf> + Sync),
        shell: Shell,
    ) -> Context<'a> {
        Context {
            locate,
            shell,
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

/// Adds the allow rule `text` to `files`' project file, or takes it out of
/// that file and the global one, leaving their deny and ask rules, their
/// hosts and a repository's configuration as they are; `Err` says why it
/// didn't, and what it did first.
fn edit_allow_rule(files: &RuleFiles, text: &str, add: bool, shell: Shell) -> Result<(), String> {
    if add && text.contains(['*', '\'', '"']) {
        return Err(NO_WILDCARD.to_owned());
    }
    let rule = Rule::parse(Decision::Allow, text, files.project())
        .map_err(|invalid| format!("Not a rule: {invalid}"))?;
    if add {
        if let Some(why) = needless(&rule, files, shell) {
            return Err(format!("Not added: {why}"));
        }
        return files
            .save(&[rule])
            .map_err(|error| format!("The rule was not saved: {error}"));
    }
    let text = rule.to_string();
    let mut removed = None;
    for path in files.global().into_iter().chain([files.project()]) {
        match disallow_in(path, &text) {
            Ok(true) => removed = Some(path),
            Ok(false) => {}
            Err(error) => {
                return Err(match removed {
                    Some(done) => format!(
                        "Took `{text}` out of {}, but not out of {}: {error}",
                        done.display(),
                        path.display()
                    ),
                    None => format!("The rule was not removed: {error}"),
                });
            }
        }
    }
    removed
        .map(drop)
        .ok_or_else(|| format!("No allow rule of yours reads `{text}`."))
}

/// Why adding `rule` would change nothing, as `files` read now: you have it
/// already, a deny refuses all it covers in `shell`, or it names a tool of an
/// MCP server you allow.
fn needless(rule: &Rule, files: &RuleFiles, shell: Shell) -> Option<String> {
    let rules = files.load();
    let text = rule.to_string();
    // The project's file is read after the global one, and named when both
    // hold the rule.
    let yours = rules
        .rules()
        .iter()
        .rfind(|held| held.decision() == Decision::Allow && held.to_string() == text);
    let already = |held: &Rule| {
        format!(
            "`{held}` is already an allow rule of yours, in {}.",
            held.source().display()
        )
    };
    yours
        .map(already)
        .or_else(|| always_denied(rule, &rules, shell))
        .or_else(|| rules.matching_tool(Decision::Allow, &text).map(already))
}
