//! A `read_output` call: the session reads back a command's or MCP tool's
//! whole output, which it saved itself, or a background command's output so
//! far, so it needs no approval.

use std::io;

use super::{Session, SessionError};
use crate::record::since_fork;
use crate::record::{
    ErrorClass, ErrorInfo, JsonObject, Op, RecordBody, Seq, ToolIntent, ToolStatus,
};
use crate::tools::ReadOutputArgs;

impl Session {
    /// Answers `call`, recording its intent and outcome.
    pub(super) fn read_output(
        &mut self,
        op: Op,
        args: JsonObject,
        call: &ReadOutputArgs,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: ReadOutputArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let id = Seq(u64::from(call.id()));
        if let Some(output) = self.command_output(id) {
            let text = call.render(output.as_bytes(), &self.redactor);
            return self.finish_call(op, ToolStatus::Ok, None, None, 0, &text);
        }
        match self.writer.saved_output(id) {
            Ok(output) => {
                let text = call.render(&output, &self.redactor);
                self.finish_call(op, ToolStatus::Ok, None, None, 0, &text)
            }
            Err(error) => {
                let before_fork = since_fork(&self.records)
                    .first()
                    .is_some_and(|first| id < first.seq);
                let text = if error.kind() == io::ErrorKind::NotFound && before_fork {
                    format!(
                        "Call {} ran before this session was forked, and its saved output stays with the original session: run or call it again if you need its output.",
                        call.id()
                    )
                } else if error.kind() == io::ErrorKind::NotFound {
                    format!(
                        "No output is saved for id {}: only a command or MCP tool whose result was cut, or a background command that printed something, has one.",
                        call.id()
                    )
                } else {
                    format!("The saved output could not be read: {}.", error.kind())
                };
                let error = ErrorInfo {
                    class: ErrorClass::Io,
                    message: text.clone(),
                };
                self.finish_call(op, ToolStatus::Error, None, Some(error), 0, &text)
            }
        }
    }
}
