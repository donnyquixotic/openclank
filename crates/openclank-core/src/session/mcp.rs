//! A call of an MCP server's tool. A server runs as you, outside the
//! sandbox, so a call asks unless an allow rule names the tool or its
//! server, auto included; in read mode every call asks and offers
//! no "always", and a deny rule refuses a call in every mode. While a rules
//! file can't be read, every call asks, as every command does. The call runs
//! on a worker thread while the session keeps serving input, and a long
//! result is cut and saved as a command's output is.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::admit::Ran;
use super::approval::Offer;
use super::change_display::change_display;
use super::{Session, SessionError, error_message};
use crate::permissions::{Decision, Rule};
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, JsonObject, Op, PermissionMode, RecordBody, ToolIntent,
    ToolStatus,
};
use crate::tools::mcp::{McpError, McpServers, server_rule};
use crate::tools::{OutputCollector, Stop, Stopped};

/// How long a call may take (Codex's default).
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a call asks.
const ASKS: &str = "A server's tool runs as you, outside the sandbox.";

impl Session {
    /// Decides the call of the tool `name` with `args`, asking unless a rule
    /// allows it, then calls it and writes the intent and outcome.
    pub(super) async fn mcp_call(
        &mut self,
        op: Op,
        servers: Arc<dyn McpServers>,
        name: String,
        args: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        if let Some(rule) = self.rules.matching_tool(Decision::Deny, &name) {
            let text = format!("The rule `{rule}` denies this tool.");
            self.finish_call(
                op,
                ToolStatus::Denied,
                Some(DenyReason::Rule),
                None,
                0,
                &text,
            )?;
            return Ok(Ran::Finished);
        }
        let read_only = self.mode() == PermissionMode::Read;
        let allowed = !read_only
            && self.rules.problems().is_empty()
            && self.rules.matching_tool(Decision::Ask, &name).is_none()
            && self.rules.matching_tool(Decision::Allow, &name).is_some();
        if !allowed {
            let display = change_display(
                &self.redactor,
                &format!("{name} {}", serde_json::Value::Object(args.clone())),
            );
            // "Don't ask again" allows the whole server, in one rule.
            let server = server_rule(&name).unwrap_or(&name);
            let offer = match &self.rule_files {
                Some(files) if !read_only => Rule::parse(Decision::Allow, server, files.project())
                    .map_or(Offer::None, |rule| Offer::Always(vec![rule])),
                _ => Offer::None,
            };
            if let Err(settled) = self
                .approve(op, display, ASKS, offer, false, cancel)
                .await?
            {
                return Ok(settled.into());
            }
        }
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: name.clone(),
            args: args.clone(),
            sandbox: None,
        }))?;
        let began = Instant::now();
        let stop = Stop::new(cancel.clone(), began + CALL_TIMEOUT);
        let called = self
            .on_worker(cancel, move || servers.call(&name, &args, &stop))
            .await?;
        let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (status, error, text) = match called {
            Ok(result) => {
                let mut output = OutputCollector::new(&*self.redactor);
                output.push(result.text.as_bytes());
                let output = output.finish();
                let text = match self.save_cut(op, &output) {
                    Some(saved) => format!("{saved}\n{}", output.shown),
                    None => output.shown,
                };
                let status = if result.failed {
                    ToolStatus::Error
                } else {
                    ToolStatus::Ok
                };
                (status, None, text)
            }
            Err(McpError::Stopped(stopped)) => {
                let (status, class, text) = match stopped {
                    Stopped::Cancelled => (
                        ToolStatus::Cancelled,
                        ErrorClass::Cancelled,
                        "The call was cancelled, and may still take effect: check before calling it again.",
                    ),
                    Stopped::TimedOut => (
                        ToolStatus::Timeout,
                        ErrorClass::Timeout,
                        "The call was stopped after 60 seconds, and may still take effect: check before calling it again.",
                    ),
                };
                let error = ErrorInfo {
                    class,
                    message: text.to_owned(),
                };
                self.finish_call(op, status, None, Some(error), duration_ms, text)?;
                return Ok(Ran::Stopped);
            }
            Err(McpError::Failed(why)) => {
                let message = error_message(&self.redactor, &why);
                let error = ErrorInfo {
                    class: ErrorClass::Execution,
                    message: message.clone(),
                };
                (ToolStatus::Error, Some(error), message)
            }
        };
        self.finish_call(op, status, None, error, duration_ms, &text)?;
        Ok(Ran::Finished)
    }
}
