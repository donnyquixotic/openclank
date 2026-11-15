//! Normalized execution and script observations share an owner while original request facts remain bound to consent.

use std::sync::Arc;

use crate::record::Policy;
use crate::redact::Redactor;
use crate::tools::Stop;
use crate::tools::command::{CommandBackend, CommandFailure, PreparedCommand};
use crate::tools::shell::input::{ScriptInput, ScriptInputError};
use crate::tools::shell::request::ShellInput;
use crate::tools::shell::screening::{PreparedScript, ScriptRefusal};

/// Preparation failures retain denial/refusal distinctions before a process exists.
#[derive(Debug, thiserror::Error)]
pub(super) enum PreparationFailure {
    #[error(transparent)]
    Command(#[from] CommandFailure),
    #[error(transparent)]
    Input(#[from] ScriptInputError),
    #[error(transparent)]
    Script(#[from] ScriptRefusal),
}

/// Metadata-only observations remain separate from the actual execution owner.
enum Form {
    Argv(Box<dyn PreparedCommand>),
    Text {
        observations: PreparedScript,
        execution: Box<dyn PreparedCommand>,
    },
}

/// Only the actual execution object may leave this owner after the final serialized recheck.
pub(super) struct PreparedShell {
    input: ShellInput,
    execution_argv: Vec<String>,
    form: Form,
}

impl PreparedShell {
    /// Resolves metadata once on the worker; script observations never become execution objects.
    pub(super) fn prepare(
        input: ShellInput,
        snapshot: Arc<Policy>,
        redactor: &Redactor,
        backend: &dyn CommandBackend,
        stop: &Stop,
    ) -> Result<Self, PreparationFailure> {
        let (form, execution_argv) = match &input {
            ShellInput::Argv(call) => (
                Form::Argv(backend.prepare(call, stop)?),
                call.argv().to_vec(),
            ),
            ShellInput::Script { source, timeout_s } => {
                let parsed = ScriptInput::parse(source, *timeout_s, redactor)?;
                let execution_argv = parsed.execution_call().argv().to_vec();
                let form = if parsed.is_text() {
                    let observations = PreparedScript::prepare(parsed, snapshot, backend, stop)?;
                    let execution = backend.prepare(observations.execution_call(), stop)?;
                    Form::Text {
                        observations,
                        execution,
                    }
                } else {
                    Form::Argv(backend.prepare(parsed.execution_call(), stop)?)
                };
                (form, execution_argv)
            }
        };
        Ok(Self {
            input,
            execution_argv,
            form,
        })
    }

    /// Borrows the actual execution object for display and timeout validation.
    pub(super) fn command(&self) -> &dyn PreparedCommand {
        match &self.form {
            Form::Argv(command)
            | Form::Text {
                execution: command, ..
            } => &**command,
        }
    }
    /// Borrows the execution object while applying a selected literal-command rule.
    pub(super) fn command_mut(&mut self) -> &mut dyn PreparedCommand {
        match &mut self.form {
            Form::Argv(command)
            | Form::Text {
                execution: command, ..
            } => &mut **command,
        }
    }
    /// Borrows held text observations; literal normalization has no text-only authority.
    pub(super) const fn script(&self) -> Option<&PreparedScript> {
        match &self.form {
            Form::Argv(_) => None,
            Form::Text { observations, .. } => Some(observations),
        }
    }
    /// Binds original request and normalized words independently of native adapter output.
    pub(super) fn matches(&self, input: &ShellInput) -> bool {
        &self.input == input && self.execution_argv == self.command().argv()
    }
    /// Drops metadata-only observations and transfers the native execution owner.
    pub(super) fn into_execution(self) -> Box<dyn PreparedCommand> {
        match self.form {
            Form::Argv(command)
            | Form::Text {
                execution: command, ..
            } => command,
        }
    }
}
