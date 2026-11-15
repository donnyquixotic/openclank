//! Held script observations are screened against snapshot restrictions and current-source denies without granting execution.

use std::sync::Arc;

use super::ShellCall;
use super::input::{ScriptInput, carries_credential};
use super::script::{Command, RedirectionKind, Word};
use crate::permissions::{
    CommandDecision, CommandRules, CommandScreenDenial, CommandSpelling, CurrentDeny, Spelling,
    SpellingRole, WorktreeCommandPatternError, command_screen, script_command_decision,
};
use crate::record::Policy;
use crate::redact::Redactor;
use crate::tools::command::{CommandBackend, CommandFailure, PreparedCommand, ScriptPathFacts};
use crate::tools::{Stop, Stopped};

mod preview;

/// One lexical command's metadata observation is not a command authorized to run.
struct ObservedCommand {
    index: usize,
    prepared: Option<Box<dyn PreparedCommand>>,
}

/// Exact source, frozen turn restrictions and native metadata retained for repeated pure rechecks.
pub struct PreparedScript {
    input: ScriptInput,
    snapshot: Arc<Policy>,
    commands: Vec<ObservedCommand>,
    redirects: Vec<Option<ScriptPathFacts>>,
}

/// Fixed pre-consent refusals never expose rejected source, path or credential bytes.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(
    feature = "test-support",
    expect(
        missing_docs,
        reason = "fixed refusal names and command/redirection indexes carry their meaning"
    )
)]
pub enum ScriptRefusal {
    /// Literal conversion must follow ordinary argv admission.
    #[error("literal script requires argv admission")]
    Literal,
    #[error("script consent requires ask or auto-edit mode")]
    Mode,
    #[error(transparent)]
    Stopped(#[from] Stopped),
    #[error("script metadata is unavailable")]
    Metadata,
    #[error("script carries a credential")]
    Credential,
    #[error("script command {index} was denied: {decision:?}")]
    Command {
        /// Zero-based lexical command position.
        index: usize,
        decision: CommandDecision,
    },
    #[error("script interpreter was denied: {0:?}")]
    Interpreter(CommandDecision),
    #[error("script redirection {index} is outside the allowed roots")]
    OutsideRedirection {
        /// Zero-based lexical redirection position.
        index: usize,
    },
    #[error("script redirection {index} names a secret exclusion")]
    SecretRedirection {
        /// Zero-based lexical redirection position.
        index: usize,
    },
    #[error(transparent)]
    Pattern(#[from] WorktreeCommandPatternError),
    #[error("complete script preview is unavailable")]
    Preview,
}

impl PreparedScript {
    /// Observes resolvable prefixes and exact redirection targets once, without spawning.
    ///
    /// Unknown words remain in lexical order. Only complete known words enter metadata-only
    /// observations; those shortened vectors are never the script's execution call.
    ///
    /// # Errors
    /// Refuses literal conversion, a stop or unavailable redirection metadata. Unavailable
    /// executable lookup remains disclosed uncertainty, rather than a resolved deny claim.
    pub fn prepare(
        input: ScriptInput,
        snapshot: Arc<Policy>,
        backend: &dyn CommandBackend,
        stop: &Stop,
    ) -> Result<Self, ScriptRefusal> {
        let analysis = input.analysis().ok_or(ScriptRefusal::Literal)?;
        let mut commands = Vec::new();
        for (index, command) in analysis.commands.iter().enumerate() {
            stop.check()?;
            let Command::Prefix { program, arguments } = command else {
                continue;
            };
            let call = ShellCall {
                argv: std::iter::once(program.clone())
                    .chain(arguments.iter().filter_map(|word| match word {
                        Word::Literal(value) => Some(value.clone()),
                        Word::Expanded(_) => None,
                    }))
                    .collect(),
                timeout_s: input.execution_call().timeout_s,
            };
            let prepared = match backend.prepare(&call, stop) {
                Ok(prepared) => Some(prepared),
                Err(CommandFailure::Preparation(_)) => None,
                Err(CommandFailure::Stopped(stopped)) => return Err(stopped.into()),
                Err(
                    CommandFailure::Spawn(_)
                    | CommandFailure::Wait(_)
                    | CommandFailure::NoExitAfterKill
                    | CommandFailure::Abandoned,
                ) => {
                    return Err(ScriptRefusal::Metadata);
                }
            };
            commands.push(ObservedCommand { index, prepared });
        }
        let mut redirects = Vec::new();
        for redirect in &analysis.redirections {
            stop.check()?;
            let path = match (&redirect.kind, &redirect.target) {
                (RedirectionKind::DupRead | RedirectionKind::DupWrite, _)
                | (_, Word::Expanded(_)) => None,
                (_, Word::Literal(value))
                    if redirect.uncertain_context && !value.starts_with('/') =>
                {
                    None
                }
                (_, Word::Literal(value)) => Some(
                    backend
                        .script_path(value, stop)
                        .map_err(|error| metadata_failure(&error))?,
                ),
            };
            redirects.push(path);
        }
        stop.check()?;
        Ok(Self {
            input,
            snapshot,
            commands,
            redirects,
        })
    }

    /// Borrows the unchanged script execution call; this is not an execution permission.
    #[must_use]
    pub const fn execution_call(&self) -> &ShellCall {
        self.input.execution_call()
    }

    /// Rechecks held facts and returns a complete fresh-answer preview, never an allow or Always.
    ///
    /// `rules` must accompany this actual live source publication, even when its policy record
    /// compares equal to the prior load. Historical policy JSON never supplies command authority.
    /// A future launch must call this again in the same serialized transition as synced intent
    /// and spawn, with no await, inbox poll or policy publication between them.
    ///
    /// # Errors
    /// Returns a fixed credential, deny, lexical outside-target, comparison or preview refusal.
    pub fn review(
        &self,
        redactor: &Redactor,
        live: &Policy,
        rules: &CommandRules,
    ) -> Result<String, ScriptRefusal> {
        let analysis = self.input.analysis().ok_or(ScriptRefusal::Literal)?;
        let source = self.input.source().ok_or(ScriptRefusal::Literal)?;
        if redactor.finds_credential(source) || carries_credential(redactor, analysis) {
            return Err(ScriptRefusal::Credential);
        }
        // Finish all derived credential screens before considering any path or deny winner.
        self.screen_values(redactor)?;
        if !matches!(
            self.snapshot.mode,
            crate::record::PermissionMode::Ask | crate::record::PermissionMode::AutoEdit
        ) {
            return Err(ScriptRefusal::Mode);
        }
        let rows = rules
            .denies()
            .iter()
            .map(|row| CurrentDeny {
                index: row.index,
                selector: row.selector.as_ref(),
                subcommands: &row.subcommands,
                any_arg: row.any_arg.as_deref(),
            })
            .collect::<Vec<_>>();
        for observed in &self.commands {
            let Some(prepared) = &observed.prepared else {
                continue;
            };
            let Command::Prefix { arguments, .. } = &analysis.commands[observed.index] else {
                return Err(ScriptRefusal::Metadata);
            };
            let facts = prepared.facts();
            let decision = script_command_decision(
                redactor,
                &self.snapshot,
                live,
                facts.view(),
                &rows,
                arguments
                    .iter()
                    .any(|word| matches!(word, Word::Expanded(_))),
            )?;
            if !matches!(decision, CommandDecision::Ask(_)) {
                return Err(ScriptRefusal::Command {
                    index: observed.index,
                    decision,
                });
            }
        }
        for (index, path) in self.redirects.iter().enumerate() {
            if let Some(path) = path {
                self.screen_redirect(redactor, live, index, path)?;
            }
        }
        self.preview(redactor, live)
    }

    fn screen_values(&self, redactor: &Redactor) -> Result<(), ScriptRefusal> {
        let command_value = self
            .commands
            .iter()
            .filter_map(|command| command.prepared.as_ref())
            .any(|command| {
                command
                    .facts()
                    .values
                    .iter()
                    .any(|value| redactor.finds_credential_bytes(value))
            });
        let path_value = self.redirects.iter().flatten().any(|path| {
            path.values
                .iter()
                .any(|value| redactor.finds_credential_bytes(value))
        });
        if command_value || path_value {
            Err(ScriptRefusal::Credential)
        } else {
            Ok(())
        }
    }

    fn screen_redirect(
        &self,
        redactor: &Redactor,
        live: &Policy,
        index: usize,
        path: &ScriptPathFacts,
    ) -> Result<(), ScriptRefusal> {
        let mut spellings = Vec::new();
        let mut relative = Vec::new();
        for absolute in std::iter::once(&path.lexical).chain(path.resolved.as_ref().ok()) {
            relative.push(relative_to(absolute, &path.worktree)?);
        }
        for (absolute, restriction) in std::iter::once(&path.lexical)
            .chain(path.resolved.as_ref().ok())
            .zip(&relative)
        {
            spellings.push(CommandSpelling {
                in_worktree: restriction.is_some(),
                restriction_spelling: restriction.as_ref().unwrap_or(absolute),
                absolute_spelling: absolute,
            });
        }
        if command_screen(
            redactor,
            &self.snapshot,
            live,
            &[],
            &spellings,
            [&path.data_roots[0], &path.data_roots[1]],
        ) == Some(CommandScreenDenial::SecretExclusion)
        {
            return Err(ScriptRefusal::SecretRedirection { index });
        }
        if spellings
            .iter()
            .any(|spelling| !spelling.in_worktree && !dev_null(spelling.absolute_spelling))
        {
            return Err(ScriptRefusal::OutsideRedirection { index });
        }
        Ok(())
    }
}

/// Coordinate conversion uses only the same held native components, never a new path lookup.
fn relative_to(path: &Spelling, worktree: &Spelling) -> Result<Option<Spelling>, ScriptRefusal> {
    path.components()
        .strip_prefix(worktree.components())
        .map(|parts| {
            Spelling::new(parts.to_vec(), SpellingRole::Traversed).ok_or(ScriptRefusal::Metadata)
        })
        .transpose()
}

/// The sandbox's session temp capability does not exist yet; only W and this exact sink qualify.
fn dev_null(path: &Spelling) -> bool {
    path.components()
        .iter()
        .map(Vec::as_slice)
        .eq([b"dev".as_slice(), b"null".as_slice()])
}

const fn metadata_failure(error: &CommandFailure) -> ScriptRefusal {
    match error {
        CommandFailure::Stopped(stopped) => ScriptRefusal::Stopped(*stopped),
        CommandFailure::Preparation(_)
        | CommandFailure::Spawn(_)
        | CommandFailure::Wait(_)
        | CommandFailure::NoExitAfterKill
        | CommandFailure::Abandoned => ScriptRefusal::Metadata,
    }
}

#[cfg(test)]
mod tests;
