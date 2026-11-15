//! Complete previews preserve source and every observation, refusing withholding or truncation before consent.

use super::super::script::RedirectionKind;
use super::{
    Command, Policy, PreparedScript, Redactor, ScriptRefusal, Spelling, Word, relative_to,
};
use crate::permissions::{CommandArgumentKind, builtin_protected, protected};
use crate::record::MAX_INLINE_BYTES;
use crate::redact::presentation_withheld;

impl PreparedScript {
    /// Builds one complete display from the same held facts used by the deny recheck.
    pub(super) fn preview(
        &self,
        redactor: &Redactor,
        live: &Policy,
    ) -> Result<String, ScriptRefusal> {
        let analysis = self.input.analysis().ok_or(ScriptRefusal::Literal)?;
        let source = self.input.source().ok_or(ScriptRefusal::Literal)?;
        let mut display = String::new();
        line(&mut display, &format!("shell script: {}", quoted(source)?))?;
        line(&mut display, "Commands (best-effort resolution):")?;
        for (index, command) in analysis.commands.iter().enumerate() {
            let description = self.command_preview(index, command, live)?;
            line(&mut display, &format!("{}. {description}", index + 1))?;
        }
        line(&mut display, "Redirections:")?;
        for (index, redirect) in analysis.redirections.iter().enumerate() {
            let observation = self.redirect_preview(index, redirect, live)?;
            line(
                &mut display,
                &format!(
                    "{}. {:?}, fd {:?}, target {}: {observation}",
                    index + 1,
                    redirect.kind,
                    redirect.descriptor,
                    words(std::slice::from_ref(&redirect.target))?
                ),
            )?;
        }
        for notice in [
            "Unresolved execution and targets have no complete deny-screening guarantee.",
            "Asks every time. Always is unavailable for shell text.",
            "No session temp directory is available before sandbox integration.",
            "Not sandboxed: runs with your access to files and the network.",
        ] {
            line(&mut display, notice)?;
        }
        if presentation_withheld(redactor, &display)
            || serde_json::to_vec(&display)
                .map_err(|_| ScriptRefusal::Preview)?
                .len()
                .saturating_sub(2)
                > MAX_INLINE_BYTES
        {
            return Err(ScriptRefusal::Preview);
        }
        Ok(display)
    }

    /// Describes one executable observation without treating the entire text as canonically bound.
    fn command_preview(
        &self,
        index: usize,
        command: &Command,
        live: &Policy,
    ) -> Result<String, ScriptRefusal> {
        let observed = self
            .commands
            .iter()
            .find(|observed| observed.index == index)
            .and_then(|observed| observed.prepared.as_ref());
        let description = match (command, observed) {
            (Command::Prefix { program, arguments }, Some(prepared)) => {
                let facts = prepared.facts();
                let protection = facts.arguments.iter().any(|argument| match argument.kind {
                    CommandArgumentKind::Path(path) => path
                        .worktree
                        .is_some_and(|names| names.iter().any(|name| self.protected(name, live))),
                    _ => false,
                });
                let uncertain = facts
                    .arguments
                    .iter()
                    .filter(|argument| matches!(argument.kind, CommandArgumentKind::Unavailable))
                    .map(|argument| argument.value)
                    .collect::<Vec<_>>();
                let git_uncertain = facts.arguments.iter().any(|argument| matches!(argument.kind, CommandArgumentKind::Path(path) if !path.outside_git));
                let uncertainty =
                    serde_json::to_string(&uncertain).map_err(|_| ScriptRefusal::Preview)?;
                format!(
                    "{} -> lookup {}; canonical {}; args {}{}; unresolved argument paths {uncertainty}{}",
                    quoted(program)?,
                    quoted(prepared.lookup())?,
                    quoted(facts.canonical)?,
                    words(arguments)?,
                    if protection {
                        "; names a protected location (fresh consent required)"
                    } else {
                        ""
                    },
                    if git_uncertain {
                        "; Git location overlaps or its check is unavailable"
                    } else {
                        ""
                    }
                )
            }
            (Command::Prefix { program, arguments }, None) => format!(
                "unresolved lookup {}; args {}",
                quoted(program)?,
                words(arguments)?
            ),
            (
                Command::Unresolved {
                    words: arguments,
                    reason,
                },
                _,
            ) => format!(
                "unresolved execution ({reason:?}); words {}",
                words(arguments)?
            ),
        };
        Ok(description)
    }

    /// Relative destinations are displayed only when their held execution context has a fixed origin.
    fn redirect_preview(
        &self,
        index: usize,
        redirect: &super::super::script::Redirection,
        live: &Policy,
    ) -> Result<String, ScriptRefusal> {
        let observation = if let Some(path) = &self.redirects[index] {
            let resolved = match &path.resolved {
                Ok(resolved) => quoted(&absolute(resolved)?)?,
                Err(kind) => format!("unresolved native path ({kind:?})"),
            };
            let protected = std::iter::once(&path.lexical)
                .chain(path.resolved.as_ref().ok())
                .map(|name| relative_to(name, &path.worktree))
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .flatten()
                .any(|name| self.protected(name, live));
            format!(
                "lexical {}; resolved {resolved}{}",
                quoted(&absolute(&path.lexical)?)?,
                if protected {
                    "; names a protected location (fresh consent required)"
                } else {
                    ""
                }
            )
        } else if matches!(
            redirect.kind,
            RedirectionKind::DupRead | RedirectionKind::DupWrite
        ) {
            "descriptor operation; no pathname destination".into()
        } else {
            "unresolved target; destination confinement is not established".into()
        };
        Ok(observation)
    }

    fn protected(&self, name: &Spelling, live: &Policy) -> bool {
        builtin_protected(name)
            || name
                .components()
                .first()
                .is_some_and(|part| part == b".git")
            || protected(&self.snapshot, name)
            || protected(live, name)
    }
}

/// Known words and unknown fragments keep their original positions without fabricated expansion.
fn words(words: &[Word]) -> Result<String, ScriptRefusal> {
    let values = words
        .iter()
        .map(|word| match word {
            Word::Literal(value) => serde_json::Value::String(value.clone()),
            Word::Expanded(fragments) => serde_json::json!({"unresolved": fragments}),
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&values).map_err(|_| ScriptRefusal::Preview)
}

fn quoted(text: &str) -> Result<String, ScriptRefusal> {
    serde_json::to_string(text).map_err(|_| ScriptRefusal::Preview)
}

/// A native name that cannot be displayed losslessly refuses before consent.
fn absolute(path: &Spelling) -> Result<String, ScriptRefusal> {
    let text =
        String::from_utf8(path.components().join(&b'/')).map_err(|_| ScriptRefusal::Preview)?;
    Ok(format!("/{text}"))
}

fn line(display: &mut String, line: &str) -> Result<(), ScriptRefusal> {
    if display.len().saturating_add(line.len()).saturating_add(1) > MAX_INLINE_BYTES {
        return Err(ScriptRefusal::Preview);
    }
    if !display.is_empty() {
        display.push('\n');
    }
    display.push_str(line);
    Ok(())
}
