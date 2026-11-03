use std::future::ready;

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

fn adapter() -> OpenAiCompatible {
    OpenAiCompatible::new(
        Endpoint {
            id: EndpointId("e".to_owned()),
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
            endpoint: EndpointId("e".to_owned()),
            model: ModelId("m".to_owned()),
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
