//! The `openai_responses` adapter against the offline fixture server: what
//! it sends, and what a reply and a failure inside one come to.

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Duration;

use super::fixture::{Fixture, Piece, Reply};
use openclank_core::provider::{
    Cache, Capabilities, ContentBlock, EndpointId, Limits, Message, MessageRole, ModelId, ModelRef,
    ModelRequest, Provider, ProviderError, Reasoning, StopReason, StreamEvent, Tags, ToolChoice,
};
use openclank_core::record::{Seq, SessionId};
use openclank_core::redact::Redactor;
use openclank_providers::Proxy;
use openclank_providers::http::Credential;
use openclank_providers::responses::{Endpoint, OpenAiResponses};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// The endpoint's key, which the redactor holds.
const KEY: &str = "fixture-key-0123456789";

const REPLY: &str = concat!(
    "event: response.created\n",
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
    "event: response.output_text.delta\n",
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Hello.\"}\n\n",
    "event: response.completed\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
);

fn adapter(fixture: &Fixture, summaries: bool) -> OpenAiResponses {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
    OpenAiResponses::new(
        Endpoint {
            id: "openai".parse::<EndpointId>().unwrap(),
            base_url: fixture.base_url(),
            credential: Some(Credential::new(KEY.to_owned())),
            reasoning_summaries: summaries,
        },
        Capabilities {
            tools: true,
            images: true,
            reasoning: Reasoning::Effort,
            cache: Cache::Automatic,
            max_context: 1_000_000,
            max_output: 128_000,
        },
        Arc::new(redactor),
        Proxy::default(),
    )
    .unwrap()
}

fn request() -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "openai".parse::<EndpointId>().unwrap(),
            model: "gpt-6.1-sol".parse::<ModelId>().unwrap(),
        },
        system: Vec::new(),
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "Hi.".to_owned(),
            }],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        effort: None,
        limits: Limits {
            max_output_tokens: 256,
            idle_timeout: Duration::from_secs(5),
            total_timeout: Duration::from_secs(20),
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    }
}

type Item = Result<StreamEvent, ProviderError>;

fn run(adapter: &OpenAiResponses, cancel_after: Option<usize>) -> Vec<Item> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cancel = CancellationToken::new();
    runtime.block_on(async {
        let mut stream = adapter.stream(request(), cancel.clone());
        let mut items = Vec::new();
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            items.push(item);
            if cancel_after == Some(items.len()) {
                cancel.cancel();
            }
        }
        items
    })
}

#[test]
fn a_reply_is_asked_of_responses_with_the_key_and_decoded() {
    let fixture = Fixture::serve(Reply::stream(REPLY));
    let items = run(&adapter(&fixture, true), None);
    assert!(items.iter().all(Result::is_ok), "{items:?}");
    assert!(items.contains(&Ok(StreamEvent::TextDelta("Hello.".to_owned()))));
    assert!(items.contains(&Ok(StreamEvent::Stop(StopReason::End))));
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done))));
    let [received] = &fixture.received()[..] else {
        panic!("expected one request");
    };
    assert!(received.head.starts_with("POST /v1/responses HTTP/1.1\r\n"));
    assert!(received.head.to_ascii_lowercase().contains(&format!(
        "authorization: bearer {}",
        KEY.to_ascii_lowercase()
    )));
    let body: Value = serde_json::from_slice(&received.body).unwrap();
    assert_eq!(body["store"], false);
    assert_eq!(body["reasoning"]["summary"], "auto");
}

#[test]
fn an_endpoint_that_asks_for_no_summaries_leaves_them_out() {
    let fixture = Fixture::serve(Reply::stream(REPLY));
    run(&adapter(&fixture, false), None);
    let body: Value = serde_json::from_slice(&fixture.received()[0].body).unwrap();
    assert_eq!(body.get("reasoning"), None);
}

#[test]
fn a_failure_inside_the_reply_is_its_status_with_the_message_after_what_came() {
    let stream = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Part\"}\n\n",
        "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"server_is_overloaded\",\"message\":\"Overloaded; fixture-key-0123456789.\"}}}\n\n",
    );
    let fixture = Fixture::serve(Reply::stream(stream));
    let items = run(&adapter(&fixture, true), None);
    assert!(items.contains(&Ok(StreamEvent::TextDelta("Part".to_owned()))));
    let Some(Err(ProviderError::Status {
        code,
        body_excerpt,
        retry_after,
        ..
    })) = items.last()
    else {
        panic!("expected a status last: {items:?}");
    };
    assert_eq!((*code, *retry_after), (503, None));
    assert!(body_excerpt.starts_with("Overloaded; "), "{body_excerpt}");
    assert!(!body_excerpt.contains(KEY), "{body_excerpt}");
    // Retried only before anything was accepted, as a 503 is.
    let error = items.last().unwrap().as_ref().unwrap_err();
    assert!(error.retryable(false) && !error.retryable(true));
}

#[test]
fn a_cancel_mid_reply_ends_it_as_cancelled() {
    let start = "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n";
    let fixture = Fixture::serve(Reply::stream_pieces(vec![
        Piece::Bytes(start.as_bytes().to_vec()),
        Piece::Hold,
    ]));
    let items = run(&adapter(&fixture, true), Some(1));
    assert!(
        matches!(items.last(), Some(Err(ProviderError::Cancelled { .. }))),
        "{items:?}"
    );
}
