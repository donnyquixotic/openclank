//! Dev-only root records exercise the private transaction before live consent is connected.

use tokio_util::sync::CancellationToken;

use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, ContentHash, Decision, InputSource, Origin,
    PermissionDecided, RecordBody, Rule, RuleRef, Seq, ToolCall, TurnEnd,
};
use crate::session::grant::transaction::Outcome;
use crate::session::{Session, SessionError};

/// The durable prefix a cross-crate fixture leaves for real recovery.
pub enum Stage {
    /// Cut with the synced answer, before any native store.
    AnswerOnly,
    /// Run storage and fresh-policy closure, or its actual failure hold.
    Commit,
}

/// Creates one pending root answer and queued input, then optionally invokes the private coordinator.
///
/// A successful closure deliberately stops before dispatch, with the turn open. A held
/// transaction follows normal error-turn finalization. No process backend is installed or run.
///
/// # Errors
/// Propagates actual record and private transaction failures.
pub async fn prepare(
    mut session: Session,
    rule: Rule,
    stage: Stage,
) -> Result<(Session, Seq, Option<RuleRef>), SessionError> {
    let input = session.submit("private grant fixture".into(), InputSource::Tui)?;
    session.start_turn(1, vec![input])?;
    let op = session.writer.next_seq();
    session.append(RecordBody::ToolCall(ToolCall {
        op,
        call_id: String::new(),
        tool: "shell".into(),
        args_display: String::new(),
        origin: Origin::User,
    }))?;
    session.append(RecordBody::PermissionDecided(PermissionDecided {
        op,
        decision: Decision::Ask,
        rule: Some(None),
        reason: "private grant fixture".into(),
        deny_reason: Some(None),
        policy: session.snapshot.seq,
        live_policy: session.live_policy(),
    }))?;
    let hash = ContentHash::of(b"private grant fixture");
    session.append(RecordBody::ApprovalRequested(ApprovalRequested {
        op,
        intent_hash: hash.clone(),
        display: "private grant fixture".into(),
        for_session: None,
    }))?;
    let answer = session.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
        op,
        intent_hash: hash,
        answer: Answer::Always,
        rule: Some(rule),
    }))?;
    session.record_input(
        "queued grant input".into(),
        InputSource::Tui,
        crate::record::InputState::Queued,
    )?;
    if matches!(stage, Stage::AnswerOnly) {
        return Ok((session, answer, None));
    }
    let cancel = CancellationToken::new();
    let reference = match session.commit_grant(answer, &cancel).await? {
        Outcome::Closed(closed) => closed.rule,
        Outcome::Held => {
            session
                .finish_turn(
                    1,
                    super::super::Totals::default(),
                    TurnEnd::Error.into(),
                    &cancel,
                )
                .await?;
            None
        }
    };
    Ok((session, answer, reference))
}
