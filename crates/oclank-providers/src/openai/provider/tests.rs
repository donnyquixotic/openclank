use std::cell::Cell;
use std::future::{poll_fn, ready};
use std::task::Poll;

use oclank_core::provider::{Limits, Message, ModelRef, Tags, ToolChoice, ToolSpec};
use oclank_core::record::{Seq, SessionId};

use super::*;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_ready_operation_past_its_deadline_times_out() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        let passed = Instant::now() - Duration::from_millis(1);
        let raced = race(ready(7), &cancel, Duration::from_secs(5), passed).await;
        assert!(matches!(raced, Raced::TimedOut));
        let ahead = Instant::now() + Duration::from_secs(5);
        let raced = race(ready(7), &cancel, Duration::from_secs(5), ahead).await;
        assert!(matches!(raced, Raced::Done(7)));
        cancel.cancel();
        let raced = race(ready(7), &cancel, Duration::from_secs(5), ahead).await;
        assert!(matches!(raced, Raced::Cancelled));
    });
}

#[test]
fn expired_provider_limits_do_not_poll_ready_operations() {
    runtime().block_on(async {
        for (idle, total) in [
            (Duration::ZERO, Duration::from_secs(5)),
            (Duration::from_secs(5), Duration::ZERO),
        ] {
            let cancel = CancellationToken::new();
            let polled = Cell::new(false);
            let operation = poll_fn(|_| {
                polled.set(true);
                Poll::Ready(7)
            });
            let raced = race(operation, &cancel, idle, Instant::now() + total).await;
            assert!(matches!(raced, Raced::TimedOut));
            assert!(!polled.get());
        }
    });
}

#[test]
fn cancellation_precedes_an_expired_provider_limit() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let raced = race(ready(7), &cancel, Duration::ZERO, Instant::now()).await;
        assert!(matches!(raced, Raced::Cancelled));
    });
}

fn adapter() -> OpenAiCompatible {
    OpenAiCompatible::new(
        Endpoint {
            id: "e".parse::<EndpointId>().unwrap(),
            base_url: "https://example.com/v1".to_owned(),
            credential: None,
            allow_local: false,
            dialect: Dialect::default(),
        },
        Capabilities {
            tools: true,
            images: false,
            reasoning: oclank_core::provider::Reasoning::None,
            cache: oclank_core::provider::Cache::None,
            max_context: 1000,
            max_output: 100,
        },
        Arc::new(Redactor::new()),
    )
    .unwrap()
}

fn request(tools: Vec<ToolSpec>) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "e".parse::<EndpointId>().unwrap(),
            model: "m".parse::<ModelId>().unwrap(),
        },
        system: Vec::new(),
        messages: vec![Message {
            role: oclank_core::provider::MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "x".repeat(250),
            }],
        }],
        tools,
        tool_choice: ToolChoice::Auto,
        effort: None,
        limits: Limits {
            max_output_tokens: 10,
            idle_timeout: Duration::from_secs(1),
            total_timeout: Duration::from_secs(1),
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    }
}

#[test]
fn the_estimate_counts_text_and_tool_definitions() {
    let adapter = adapter();
    // 250 bytes at twelve tokens per twenty-five.
    assert_eq!(
        adapter.estimate_input_tokens(&request(Vec::new())).tokens,
        120
    );
    let tool = ToolSpec {
        name: "n".repeat(10),
        description: "d".repeat(238),
        parameters: oclank_core::record::JsonObject::new(),
    };
    // 250 more bytes: the name, the description and `{}`.
    assert_eq!(
        adapter.estimate_input_tokens(&request(vec![tool])).tokens,
        240
    );
}

#[test]
fn the_estimate_counts_each_image_and_each_tool_uses_name_and_arguments() {
    let adapter = adapter();
    let mut args = oclank_core::record::JsonObject::new();
    // `{"k":"…"}` with 232 bytes of value is 240 bytes, and the name 10 more.
    args.insert("k".to_owned(), serde_json::Value::String("v".repeat(232)));
    let mut with_blocks = request(Vec::new());
    with_blocks.messages.push(Message {
        role: oclank_core::provider::MessageRole::Assistant,
        content: vec![
            ContentBlock::ToolUse {
                id: "c1".to_owned(),
                name: "n".repeat(10),
                disposition: oclank_core::provider::Disposition::Executable,
                args,
                display: None,
            },
            ContentBlock::Image {
                media_type: "image/png".to_owned(),
                payload: serde_json::from_value(
                    serde_json::json!({"payload": "5-image-0", "bytes": 1, "hash": "a".repeat(64)}),
                )
                .unwrap(),
                hash: serde_json::from_value(serde_json::json!("a".repeat(64))).unwrap(),
                bytes: 1,
            },
        ],
    });
    // The text's 120, the tool use's 120, and one image's 1600.
    assert_eq!(adapter.estimate_input_tokens(&with_blocks).tokens, 1840);
}
