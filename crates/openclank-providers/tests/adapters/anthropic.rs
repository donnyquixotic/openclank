//! The `anthropic_messages` adapter against the offline fixture server:
//! what it sends, and what a streamed reply and a failure come to.

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Duration;

use super::fixture::{Fixture, Piece, Reply};
use openclank_core::provider::{
    Cache, Capabilities, ContentBlock, EndpointId, Limits, Message, MessageRole, ModelId, ModelRef,
    ModelRequest, Protocol, Provider, ProviderError, Reasoning, StopReason, StreamEvent, Tags,
    ToolChoice,
};
use openclank_core::record::{Seq, SessionId};
use openclank_core::redact::Redactor;
use openclank_providers::Proxy;
use openclank_providers::anthropic::{AnthropicMessages, Endpoint};
use openclank_providers::http::Credential;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// The endpoint's key, which the redactor holds.
const KEY: &str = "fixture-anthropic-key-0123456789";

const OK_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":9}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Héllo\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

fn adapter(fixture: &Fixture) -> AnthropicMessages {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
    AnthropicMessages::new(
        Endpoint {
            id: "anthropic".parse::<EndpointId>().unwrap(),
            base_url: format!("http://{}", fixture.address),
            credential: Some(Credential::new(KEY.to_owned())),
        },
        Capabilities {
            tools: true,
            images: false,
            reasoning: Reasoning::Effort,
            cache: Cache::Automatic,
            max_context: 200_000,
            max_output: 64_000,
        },
        Arc::new(redactor),
        Proxy::default(),
    )
    .unwrap()
}

fn request() -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "anthropic".parse::<EndpointId>().unwrap(),
            model: "claude-model".parse::<ModelId>().unwrap(),
        },
        system: Vec::new(),
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: format!("Hi. My key is {KEY}."),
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

fn run(adapter: &AnthropicMessages) -> Vec<Result<StreamEvent, ProviderError>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut stream = adapter.stream(request(), CancellationToken::new());
        let mut items = Vec::new();
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            items.push(item);
        }
        items
    })
}

#[test]
fn a_reply_is_asked_for_with_the_key_in_one_header_and_decoded() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    let adapter = adapter(&fixture);
    assert_eq!(adapter.protocol(), Protocol::AnthropicMessages);
    let model = "claude-model".parse::<ModelId>().unwrap();
    assert_eq!(adapter.capabilities(&model).cache, Cache::Breakpoints);
    let items = run(&adapter);
    assert!(items.iter().all(Result::is_ok), "{items:?}");
    assert!(items.contains(&Ok(StreamEvent::TextDelta("Héllo".to_owned()))));
    assert!(items.contains(&Ok(StreamEvent::Stop(StopReason::End))));
    assert_eq!(items.last(), Some(&Ok(StreamEvent::Done)));

    let [received] = &fixture.received()[..] else {
        panic!("expected one request");
    };
    assert!(
        received.head.starts_with("POST /v1/messages HTTP/1.1\r\n"),
        "{}",
        received.head
    );
    let lines: Vec<String> = received.head.lines().map(str::to_ascii_lowercase).collect();
    for header in [
        format!("x-api-key: {}", KEY.to_ascii_lowercase()),
        "anthropic-version: 2026-10-21".to_owned(),
        "anthropic-beta: thinking-binding-controls-2026-08-01".to_owned(),
        "accept: text/event-stream".to_owned(),
    ] {
        assert!(lines.contains(&header), "{header} in {lines:?}");
    }
    assert!(!lines.iter().any(|line| line.starts_with("authorization")));
    let body: Value = serde_json::from_slice(&received.body).unwrap();
    assert_eq!(body["model"], "claude-model");
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert!(!String::from_utf8_lossy(&received.body).contains(KEY));
}

#[test]
fn a_status_is_reported_with_a_redacted_excerpt() {
    let fixture = Fixture::serve(Reply {
        status: 529,
        headers: vec![("content-type", "application/json".to_owned())],
        body: vec![Piece::Bytes(
            format!("{{\"type\":\"error\",\"error\":{{\"type\":\"overloaded_error\",\"message\":\"busy {KEY}\"}}}}")
                .into_bytes(),
        )],
    });
    let items = run(&adapter(&fixture));
    let [
        Err(ProviderError::Status {
            code, body_excerpt, ..
        }),
    ] = &items[..]
    else {
        panic!("expected one status failure, got {items:?}");
    };
    assert_eq!(*code, 529);
    assert!(body_excerpt.contains("overloaded_error"));
    assert!(!body_excerpt.contains(KEY));
}
