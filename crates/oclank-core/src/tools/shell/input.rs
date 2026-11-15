//! Screened script input retains either literal execution words or the exact POSIX-shell source and lexical facts.

use super::script::{self, Analysis, Assignment, Classified, Command, InvalidScript, Word};
use super::{MAX_BYTES, MAX_TIMEOUT_S, ShellCall};
use crate::redact::Redactor;

/// Returns a complete quoted source line only after bounded syntax and decoded-value screening.
///
/// No paths are observed and no expansion executes. Unsupported, oversized or credential-bearing
/// source is withheld, including during recovery where recorded arguments are not trusted as safe
/// presentation. This is a display, never an execution permission.
#[must_use]
pub fn script_source_preview(source: &str, redactor: &Redactor) -> Option<String> {
    ScriptInput::parse(source, 1, redactor).ok()?;
    let display = format!("shell script: {}", serde_json::to_string(source).ok()?);
    if display.len() > crate::record::MAX_INLINE_BYTES
        || crate::redact::presentation_withheld(redactor, &display)
        || serde_json::to_vec(&display).ok()?.len().saturating_sub(2)
            > crate::record::MAX_INLINE_BYTES
    {
        None
    } else {
        Some(display)
    }
}

/// Private preparation output, without command admission or execution permission.
pub struct ScriptInput(Form);

/// Literal conversion and complex source retain different execution and screening facts.
enum Form {
    Literal(ShellCall),
    Text { call: ShellCall, analysis: Analysis },
}

/// Fixed failures never carry rejected source or credential bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ScriptInputError {
    #[error("script or timeout exceeds the input bounds")]
    /// Includes NUL, source length, syntax complexity and timeout bounds.
    Bounds,
    #[error("script carries a credential")]
    /// A raw or decoded retained value matched the credential screen.
    Credential,
    #[error("unsupported shell syntax: {0}; use argv or simplify the script")]
    /// No partial facts survive an unsupported parser or dialect form.
    Unsupported(&'static str),
    #[error("script is not valid supported POSIX syntax")]
    /// The grammar rejected the source without exposing it in the error.
    Syntax,
}

impl ScriptInput {
    /// Screens bounded raw and decoded values before retaining any preparation output.
    ///
    /// # Errors
    ///
    /// Returns a fixed input failure. Unsupported parser forms are refusals, not unresolved
    /// command facts or permission to run without deny screening. Each refusal identifies
    /// the unsupported form so the caller can use argv or simplify the source.
    /// The bounded subset refuses valid `/bin/sh` heredocs, escaped newlines, double-quoted
    /// parameter operands such as `"${VAR:-fallback}"`, and even literal `function` tokens.
    /// An unsupported refusal does not claim that the source is invalid shell syntax.
    pub fn parse(
        source: &str,
        timeout_s: u64,
        redactor: &Redactor,
    ) -> Result<Self, ScriptInputError> {
        if source.is_empty()
            || source.len() > MAX_BYTES
            || source.contains('\0')
            || !(1..=MAX_TIMEOUT_S).contains(&timeout_s)
        {
            return Err(ScriptInputError::Bounds);
        }
        if redactor.finds_credential(source) {
            return Err(ScriptInputError::Credential);
        }
        match script::classify(source).map_err(input_error)? {
            Classified::Argv(argv) => {
                if argv.iter().any(|word| redactor.finds_credential(word)) {
                    return Err(ScriptInputError::Credential);
                }
                Ok(Self(Form::Literal(ShellCall { argv, timeout_s })))
            }
            Classified::Text(analysis) => {
                if source.len() > MAX_BYTES - 9 {
                    return Err(ScriptInputError::Bounds);
                }
                if carries_credential(redactor, &analysis) {
                    return Err(ScriptInputError::Credential);
                }
                Ok(Self(Form::Text {
                    call: ShellCall {
                        argv: vec!["/bin/sh".into(), "-c".into(), source.into()],
                        timeout_s,
                    },
                    analysis,
                }))
            }
        }
    }

    /// Borrows literal words or exactly `/bin/sh -c <source>`, without granting execution.
    ///
    /// Complex source is at most 8,183 bytes: the fixed wrapper contributes nine more
    /// bytes to the existing 8,192-byte native argv bound. Literal validation is unchanged.
    #[must_use]
    pub const fn execution_call(&self) -> &ShellCall {
        match &self.0 {
            Form::Literal(call) | Form::Text { call, .. } => call,
        }
    }

    /// Distinguishes an actual shell invocation from a literal conversion.
    #[must_use]
    pub const fn is_text(&self) -> bool {
        matches!(self.0, Form::Text { .. })
    }

    /// Borrows the complete original source only when a shell is required.
    #[must_use]
    pub fn source(&self) -> Option<&str> {
        match &self.0 {
            Form::Text { call, .. } => call.argv().get(2).map(String::as_str),
            Form::Literal(_) => None,
        }
    }

    /// Borrows literal executable prefixes with retained lookup context, not native bindings.
    #[cfg_attr(
        not(any(test, feature = "test-support")),
        expect(
            dead_code,
            reason = "The native conformance fixtures inspect literal prefix order"
        )
    )]
    pub fn literal_programs(&self) -> impl Iterator<Item = &str> {
        let commands = match &self.0 {
            Form::Text { analysis, .. } => analysis.commands.as_slice(),
            Form::Literal(_) => &[],
        };
        commands.iter().filter_map(|command| match command {
            Command::Prefix { program, .. } => Some(program.as_str()),
            Command::Unresolved { .. } => None,
        })
    }

    /// Borrows lexical facts only for text; literal conversion belongs to ordinary argv admission.
    pub(super) const fn analysis(&self) -> Option<&Analysis> {
        match &self.0 {
            Form::Text { analysis, .. } => Some(analysis),
            Form::Literal(_) => None,
        }
    }
}

/// Every retained literal fragment is screened; unknown expansions are never invented values.
pub(super) fn carries_credential(redactor: &Redactor, analysis: &Analysis) -> bool {
    analysis.commands.iter().any(|command| match command {
        Command::Prefix { program, arguments } => {
            redactor.finds_credential(program)
                || arguments.iter().any(|word| word_credential(redactor, word))
        }
        Command::Unresolved { words, .. } => {
            words.iter().any(|word| word_credential(redactor, word))
        }
    }) || analysis
        .assignments
        .iter()
        .any(|assignment| assignment_credential(redactor, assignment))
        || analysis
            .redirections
            .iter()
            .any(|redirection| word_credential(redactor, &redirection.target))
        || analysis
            .other_words
            .iter()
            .any(|word| word_credential(redactor, word))
}

/// Only a completely literal value can regain the assignment's credential-pattern context.
fn assignment_credential(redactor: &Redactor, assignment: &Assignment) -> bool {
    word_credential(redactor, &assignment.value)
        || match &assignment.value {
            Word::Literal(value) => crate::redact::secret_assignment(&assignment.name, value),
            Word::Expanded(_) => false,
        }
}

/// A fragment remains separate across unknown expansions instead of fabricating concatenation.
fn word_credential(redactor: &Redactor, word: &Word) -> bool {
    match word {
        Word::Literal(word) => redactor.finds_credential(word),
        Word::Expanded(fragments) => fragments.iter().any(|word| redactor.finds_credential(word)),
    }
}

/// Maps parser failures without retaining their rejected source or payload.
const fn input_error(error: InvalidScript) -> ScriptInputError {
    match error {
        InvalidScript::Input | InvalidScript::Complexity => ScriptInputError::Bounds,
        InvalidScript::Unsupported(reason) => ScriptInputError::Unsupported(reason),
        InvalidScript::Syntax => ScriptInputError::Syntax,
    }
}

#[cfg(test)]
mod tests;
