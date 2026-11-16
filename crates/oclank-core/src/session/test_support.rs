//! Dev-only fixtures drive approved commands through the ordinary call loop and native worker without enabling shell offering.

pub mod grants;

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, intent_hash};
use super::calls::{Called, ToolUse};
use super::shell::Admission;
use super::{Session, SessionError};
use crate::frontend::{Command, Submission};
use crate::provider::Disposition;
use crate::record::{
    Accounting, Answer, ApprovalAnswered, ApprovalRequested, InputSource, JsonObject, ModelOutput,
    Money, Op, Purpose, RecordBody, RequestOutcome, RequestReserved, RequestStatus, Role, Spill,
    StopReason, StoredBlock, Usage,
};
use crate::tools::command::CommandBackend;
use crate::tools::{ShellCall, Stop};

/// The next turn's private approved calls and their native adapter.
pub(super) struct CommandFixture {
    backend: Arc<dyn CommandBackend>,
    args: JsonObject,
}

/// Installs a two-call, explicitly yes-approved fixture for the next turn only.
///
/// The feature is a dev dependency for cross-crate native boundary tests. No production
/// offering changes; ordinary run/turn/call error propagation remains in use.
pub fn install_approved_command(
    session: &mut Session,
    backend: Arc<dyn CommandBackend>,
    args: JsonObject,
) {
    session.command_fixture = Some(CommandFixture { backend, args });
}

impl Session {
    /// Emits a deterministic output, then enters ordinary sequential call propagation.
    pub(super) async fn test_command_output(
        &mut self,
        fixture: CommandFixture,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let request = self.writer.next_seq();
        self.append(RecordBody::RequestReserved(RequestReserved {
            op: request,
            attempt: 1,
            purpose: Purpose::Turn,
            role: Role::Implementer,
            endpoint: self.active.model.endpoint.to_string(),
            model: self.active.model.model.to_string(),
            reservation_usd: Money::ZERO,
            budget_remaining_usd: None,
            prefix_hash: self.prefix_hash(),
            output_limit: 4096,
        }))?;
        let content = (0..2)
            .map(|index| StoredBlock::ToolUse {
                id: format!("fixture-{index}"),
                name: "shell".into(),
                disposition: Disposition::Executable,
                args: Spill::Inline(fixture.args.clone()),
                display: None,
            })
            .collect();
        let output = self.append(RecordBody::ModelOutput(ModelOutput {
            op: request,
            attempt: 1,
            content,
            partial: false,
            truncated_output: false,
        }))?;
        self.append(RecordBody::RequestOutcome(RequestOutcome {
            op: request,
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage::default(),
            accounting: Accounting::Released,
            cost_usd: crate::record::Cost::default(),
            stop_reason: Some(StopReason::ToolUse),
        }))?;
        self.handle(
            super::inbox::Inbound::Command(Command::Submit(Submission {
                text: "queued before native halt".into(),
                attachments: vec![],
                images: vec![],
                source: InputSource::Stdin,
            })),
            Some(cancel),
        )?;
        let uses = (0..2)
            .map(|index| {
                ToolUse::approved_fixture(index, Arc::clone(&fixture.backend), fixture.args.clone())
            })
            .collect();
        self.answer(Called { output, uses }, false, cancel).await?;
        Ok(())
    }

    /// Records an explicit fixture answer before the production guarded launch transition.
    pub(super) async fn test_approved_command(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        args: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let call = ShellCall::validate(&args).map_err(|_| SessionError::PreparedCommandMismatch)?;
        let stop = Stop::new(cancel.clone(), Instant::now() + call.timeout());
        let (worker, prepared) = self
            .prepare_shell(backend, call.into(), stop, cancel)
            .await?;
        let Ok(prepared) = prepared else {
            worker.finish();
            return Err(SessionError::ToolWorker);
        };
        match self.decide_shell(op, prepared.command().facts().view())? {
            Admission::Settled => {
                worker.finish();
                return Ok(Ran::Finished);
            }
            Admission::Allow(_) => {
                worker.finish();
                return Err(SessionError::PreparedCommandMismatch);
            }
            Admission::Ask(_) => {}
        }
        let hash = intent_hash("shell", &args, self.writer.worktree(), None, &[]);
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash.clone(),
            display: "shell: native recovery fixture".into(),
            for_session: None,
        }))?;
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash,
            answer: Answer::Yes,
            rule: None,
        }))?;
        self.launch_shell(
            worker,
            prepared,
            op,
            args,
            cancel,
            super::shell::LaunchApproval::Yes,
        )
        .await
    }
}

/// A finite scripted provider stream for cross-crate ordinary-step tests.
pub fn event_stream(
    events: Vec<crate::provider::StreamEvent>,
) -> crate::provider::BoxStream<
    'static,
    Result<crate::provider::StreamEvent, crate::provider::ProviderError>,
> {
    struct Events(std::vec::IntoIter<crate::provider::StreamEvent>);
    impl futures_core::Stream for Events {
        type Item = Result<crate::provider::StreamEvent, crate::provider::ProviderError>;
        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.get_mut().0.next().map(Ok))
        }
    }
    Box::pin(Events(events.into_iter()))
}
