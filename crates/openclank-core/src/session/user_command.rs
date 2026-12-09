//! A `!command` you type in the terminal: it runs without asking, between
//! turns and through the session's command backend, and its result waits
//! for the next message, which delivers both to the model. It starts no
//! turn of its own.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::record::{CommandRan, CommandStarted, Exit, RecordBody, Sandbox, Seq};
use crate::tools::{DEFAULT_TIMEOUT_S, OutputCollector, ShellCall, Stop};

impl Session {
    /// Runs each queued `!command` that has not run, oldest first, until the
    /// session quits; Ctrl-C stops the one running.
    pub(super) async fn run_user_commands(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        while !self.quitting {
            let Some((input, command)) = self.fold()?.commands.into_iter().next() else {
                break;
            };
            self.run_user_command(input, command, &quit.child_token())
                .await?;
            self.quitting |= quit.is_cancelled();
        }
        Ok(())
    }

    /// Runs `command`, from the `user_input` record `input`, as it was typed
    /// when this process has it: the record holds it redacted. Its start is
    /// synced first, then how it ended is recorded with its output.
    async fn run_user_command(
        &mut self,
        input: Seq,
        command: String,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some(backend) = self.shell.as_ref().map(Arc::clone) else {
            return self.append_ran(input, None, "Commands cannot run here.".to_owned());
        };
        self.append_synced(RecordBody::CommandStarted(CommandStarted { input }))?;
        let command = self.typed.remove(&input).unwrap_or(command);
        let call = ShellCall::new(command, DEFAULT_TIMEOUT_S);
        let stop = Stop::new(cancel.clone(), Instant::now() + call.timeout());
        let redactor = Arc::clone(&self.redactor);
        let (ended, output) = self
            .on_worker(cancel, move || {
                let mut output = OutputCollector::new(redactor);
                let ended = backend.run(&call, Sandbox::Outside, &stop, &mut |bytes| {
                    output.push(bytes);
                });
                (ended, output.finish())
            })
            .await?;
        let timed_out =
            format!("The command reached its {DEFAULT_TIMEOUT_S}-second timeout and was stopped.");
        let described = self.describe(input, ended, Sandbox::Outside, &output, &timed_out);
        self.append_ran(input, described.exit, described.text)
    }

    fn append_ran(
        &mut self,
        input: Seq,
        exit: Option<Exit>,
        text: String,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::CommandRan(CommandRan { input, exit, text }))?;
        Ok(())
    }
}
