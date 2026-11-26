//! The short request setup makes to confirm that the endpoint answers with
//! the chosen model and key, before anything is saved.

use std::future::poll_fn;
use std::time::Duration;

use openclank_core::provider::{
    ContentBlock, Limits, Message, MessageRole, ModelRef, ModelRequest, Tags, ToolChoice,
};
use openclank_core::record::{Seq, SessionId};
use tokio_util::sync::CancellationToken;

use crate::connect::Connection;

/// The output the request may take: enough for any model to answer, and a
/// fraction of a cent at any listed price.
const OUTPUT_TOKENS: u32 = 16;

/// Sends one short request to `model` through `connection` and reads the
/// whole answer; the failure, redacted, when there is one.
pub(crate) fn probe(model: &ModelRef, connection: &Connection) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let request = ModelRequest {
        model: model.clone(),
        system: Vec::new(),
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "Reply with OK.".to_owned(),
            }],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        effort: None,
        limits: Limits {
            max_output_tokens: OUTPUT_TOKENS,
            idle_timeout: Duration::from_secs(30),
            total_timeout: Duration::from_secs(60),
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    };
    runtime.block_on(async {
        let mut stream = connection
            .provider
            .stream(request, CancellationToken::new());
        while let Some(event) = poll_fn(|context| stream.as_mut().poll_next(context)).await {
            if let Err(error) = event {
                return Err(connection.redactor.redact(&error.to_string()).into_owned());
            }
        }
        Ok(())
    })
}
