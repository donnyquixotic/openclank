//! A `web_fetch` call: a host on the documentation list or one a rules file
//! lists is fetched at once; any other asks first, offering to save it. The
//! fetch runs on a worker thread while the session keeps serving input, and
//! the model gets the page's text.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::admit::Ran;
use super::approval::Offer;
use super::{Session, SessionError, error_message};
use crate::permissions::{ANY_HOST, fetch_allowed};
use crate::record::{
    ErrorClass, ErrorInfo, JsonObject, Op, PermissionMode, RecordBody, ToolIntent, ToolStatus,
};
use crate::tools::web_fetch::{FetchError, Fetcher, Refused, result};
use crate::tools::{Stop, WebFetchArgs};

/// How long a fetch may take, redirects included.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

impl Session {
    /// Checks the call's URL, asks unless its host is on the documentation
    /// list, then fetches it and writes the intent and outcome.
    pub(super) async fn web_fetch(
        &mut self,
        op: Op,
        backend: Arc<dyn Fetcher>,
        args: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let call = match WebFetchArgs::validate(&args) {
            Ok(call) => call,
            Err(Refused::Arguments(invalid)) => {
                self.invalid_arguments(op, WebFetchArgs::NAME, &invalid)?;
                return Ok(Ran::Finished);
            }
            Err(refused) => {
                self.fetch_failed(op, ErrorClass::PreExecution, &refused.to_string(), 0)?;
                return Ok(Ran::Finished);
            }
        };
        let anywhere = self.mode() == PermissionMode::FullAuto && self.rules.allows_fetch(ANY_HOST);
        if !fetch_allowed(call.host()) && !self.rules.allows_fetch(call.host()) && !anywhere {
            let display = format!("Fetch {}", call.url());
            let why = format!("{} is not on the documentation list.", call.host());
            let offer = if self.rule_files.is_some() {
                Offer::AlwaysFetch(call.host().to_owned())
            } else {
                Offer::None
            };
            if let Err(settled) = self
                .approve(op, display, &why, offer, false, cancel)
                .await?
            {
                return Ok(settled.into());
            }
        }
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: WebFetchArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let began = Instant::now();
        let stop = Stop::new(cancel.clone(), began + FETCH_TIMEOUT);
        let url = call.url().clone();
        let fetched = self
            .on_worker(cancel, move || backend.fetch(&url, &stop))
            .await?;
        let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        match fetched {
            Ok(fetched) => {
                let text = result(call.url(), &fetched, &self.redactor);
                self.finish_call(op, ToolStatus::Ok, None, None, duration_ms, &text)?;
                Ok(Ran::Finished)
            }
            Err(FetchError::Stopped(stopped)) => {
                let timed_out = format!(
                    "{} was stopped at its {}-second limit.",
                    WebFetchArgs::NAME,
                    FETCH_TIMEOUT.as_secs()
                );
                self.stopped(op, stopped, &timed_out, duration_ms)?;
                Ok(Ran::Stopped)
            }
            Err(failure) => {
                let class = match failure {
                    FetchError::Status(_) | FetchError::NotText(_) => ErrorClass::Execution,
                    FetchError::Failed(_) | FetchError::Stopped(_) => ErrorClass::Io,
                };
                self.fetch_failed(op, class, &failure.to_string(), duration_ms)?;
                Ok(Ran::Finished)
            }
        }
    }

    /// Writes the outcome of a fetch that failed with `message`.
    fn fetch_failed(
        &mut self,
        op: Op,
        class: ErrorClass,
        message: &str,
        duration_ms: u64,
    ) -> Result<(), SessionError> {
        let message = error_message(&self.redactor, message);
        let error = ErrorInfo {
            class,
            message: message.clone(),
        };
        self.finish_call(
            op,
            ToolStatus::Error,
            None,
            Some(error),
            duration_ms,
            &message,
        )
    }
}
