//! The requests setup makes before anything is saved: the list of models a
//! local server serves, and the short request that confirms that the
//! endpoint answers with the chosen model and key, and that the model calls
//! a tool it is offered.

use std::future::poll_fn;
use std::time::Duration;

use openclank_core::provider::{
    ContentBlock, Limits, Message, MessageRole, ModelRef, ModelRequest, StopReason, StreamEvent,
    Tags, ToolChoice, ToolSpec,
};
use openclank_core::record::{JsonObject, Seq, SessionId};
use tokio_util::sync::CancellationToken;

use crate::connect::{self, Connection};
use crate::keys::Key;

/// The output the request may take: room for a thinking model to think
/// before it calls the tool, and at most a few cents at any listed price.
const OUTPUT_TOKENS: u32 = 128;

/// The longest the whole request may take.
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// The tool the request offers, which nothing runs.
const TOOL: &str = "check";

/// How the model answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// It called a tool.
    Called,
    /// It finished without calling one.
    NoCall,
    /// It reached the output limit before calling one, as a model still
    /// thinking does.
    CutOff,
}

/// The models the server at `base_url` lists, asked with `key`; `None`
/// when it can't say.
pub(crate) fn served(base_url: &str, key: Option<&Key>) -> Option<Vec<String>> {
    let proxy = connect::proxy().ok()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let credential = key.cloned().map(Key::into_credential);
    runtime.block_on(openclank_providers::openai::served(
        base_url,
        credential.as_ref(),
        &proxy,
    ))
}

/// Sends one short request to `model` through `connection`, offering it a
/// tool, and reads the whole answer; the failure, redacted, when there is
/// one.
pub(crate) fn probe(model: &ModelRef, connection: &Connection) -> Result<Answer, String> {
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
                text: format!("Call the {TOOL} tool."),
            }],
        }],
        tools: vec![ToolSpec {
            name: TOOL.to_owned(),
            description: "Confirms that tool calls work; takes no arguments.".to_owned(),
            parameters: JsonObject::from_iter([
                ("type".to_owned(), "object".into()),
                ("properties".to_owned(), JsonObject::new().into()),
            ]),
        }],
        tool_choice: ToolChoice::Auto,
        effort: None,
        limits: Limits {
            max_output_tokens: OUTPUT_TOKENS,
            idle_timeout: Duration::from_secs(30),
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    };
    let answer = async {
        let mut stream = connection
            .provider
            .stream(request, CancellationToken::new());
        let mut answer = Answer::NoCall;
        while let Some(event) = poll_fn(|context| stream.as_mut().poll_next(context)).await {
            match event {
                Err(error) => {
                    return Err(connection.redactor.redact(&error.to_string()).into_owned());
                }
                Ok(StreamEvent::ToolCallStart { .. }) => answer = Answer::Called,
                Ok(StreamEvent::Stop(StopReason::MaxTokens)) if answer == Answer::NoCall => {
                    answer = Answer::CutOff;
                }
                Ok(_) => {}
            }
        }
        Ok(answer)
    };
    runtime.block_on(async {
        tokio::time::timeout(TIME_LIMIT, answer)
            .await
            .unwrap_or_else(|_| Err("no full answer within a minute".to_owned()))
    })
}
