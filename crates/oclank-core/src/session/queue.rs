//! Input you send while a turn runs: a step delivers the messages at the
//! head of the queue before its next request, and Up takes the queue back
//! into the input box until then (D93). A `!command` or a skill waits for
//! the turn's end and holds what is queued behind it.

use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::record::{InputDelivered, InputReturned, RecordBody, Seq, UserInput};

impl Session {
    /// Delivers to the running turn the queued messages ahead of the first
    /// `!command` or skill, then attaches their files.
    pub(super) async fn deliver_queued(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let queued = self.fold()?.queued;
        let ready: Vec<Seq> = queued
            .into_iter()
            .take_while(|&seq| self.input(seq).is_some_and(|input| self.is_message(input)))
            .collect();
        if ready.is_empty() {
            return Ok(());
        }
        self.append(RecordBody::InputDelivered(InputDelivered {
            inputs: ready.clone(),
        }))?;
        self.attach_files(&ready, cancel).await
    }

    /// Gives every input still queued back to the input box, messages
    /// before commands so that Enter doesn't run a message as a command.
    pub(super) fn take_back(&mut self, running: bool) -> Result<(), SessionError> {
        if !running {
            return Ok(());
        }
        let (mut inputs, commands): (Vec<Seq>, Vec<Seq>) =
            self.fold()?.queued.into_iter().partition(|&seq| {
                self.input(seq)
                    .is_none_or(|input| input.command().is_none())
            });
        inputs.extend(commands);
        if inputs.is_empty() {
            return Ok(());
        }
        for seq in &inputs {
            self.typed.remove(seq);
        }
        let text = self.texts(&inputs);
        self.append(RecordBody::InputReturned(InputReturned { inputs, text }))?;
        Ok(())
    }

    /// The texts of `inputs`, one per line, as the input box takes them.
    pub(super) fn texts(&self, inputs: &[Seq]) -> String {
        inputs
            .iter()
            .filter_map(|&seq| self.input(seq).map(|input| input.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The input the record `seq` holds.
    fn input(&self, seq: Seq) -> Option<&UserInput> {
        self.records
            .iter()
            .find(|record| record.seq == seq)
            .and_then(|record| match &record.body {
                RecordBody::UserInput(input) => Some(input),
                _ => None,
            })
    }

    /// Whether `input` is a message a step may deliver: neither a
    /// `!command` nor a skill's `/name`.
    fn is_message(&self, input: &UserInput) -> bool {
        input.command().is_none()
            && self
                .skills
                .invoked(&input.text, self.rules.exclusions(), &self.redactor)
                .is_none()
    }
}
