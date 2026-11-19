use std::time::Duration;

use oclank_core::provider::{
    Disposition, EndpointId, Limits, ModelId, ModelRef, RefusedReason, SystemBlock, Tags, ToolSpec,
};
use oclank_core::record::{Seq, SessionId};
use serde_json::{Value, json};

use super::*;
use crate::body::MAX_REQUEST_BYTES;

fn capabilities(reasoning: Reasoning, cache: Cache) -> Capabilities {
    Capabilities {
        tools: true,
        images: false,
        reasoning,
        cache,
        max_context: 200_000,
        max_output: 64_000,
    }
}

fn request(messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "anthropic".parse::<EndpointId>().unwrap(),
            model: "claude-model".parse::<ModelId>().unwrap(),
        },
        system: vec![
            SystemBlock {
                text: "Be careful. ".to_owned(),
                cache_boundary: true,
            },
            SystemBlock {
                text: "Be brief.".to_owned(),
                cache_boundary: false,
            },
        ],
        messages,
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        effort: None,
        limits: Limits {
            max_output_tokens: 8_000,
            idle_timeout: Duration::from_secs(60),
            total_timeout: Duration::from_secs(600),
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    }
}

fn message(role: MessageRole, content: Vec<ContentBlock>) -> Message {
    Message { role, content }
}

fn text(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_owned(),
    }
}

fn sent(request: &ModelRequest, capabilities: &Capabilities) -> Value {
    let bytes = body(request, capabilities, &Redactor::new()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn plain() -> Capabilities {
    capabilities(Reasoning::None, Cache::None)
}

#[test]
fn a_conversation_goes_out_with_tool_results_in_user_messages() {
    let args: JsonObject = serde_json::from_value(json!({"path": "a.rs"})).unwrap();
    let request = request(vec![
        message(MessageRole::User, vec![text("Read a.rs.")]),
        message(
            MessageRole::Assistant,
            vec![
                text("Reading."),
                ContentBlock::ToolUse {
                    id: "toolu_1".to_owned(),
                    name: "read".to_owned(),
                    disposition: Disposition::Executable,
                    args,
                    display: None,
                },
            ],
        ),
        message(
            MessageRole::Tool,
            vec![ContentBlock::ToolResult {
                tool_use_id: "toolu_1".to_owned(),
                text: "fn main() {}".to_owned(),
                is_error: false,
            }],
        ),
        // Input queued behind the results joins their user message.
        message(MessageRole::User, vec![text("Then stop.")]),
    ]);
    let body = sent(&request, &plain());
    assert_eq!(body["model"], "claude-model");
    assert_eq!(body["max_tokens"], 8_000);
    assert_eq!(body["stream"], true);
    assert_eq!(
        body["system"],
        json!([{"type": "text", "text": "Be careful. "}, {"type": "text", "text": "Be brief."}])
    );
    assert_eq!(
        body["messages"],
        json!([
            {"role": "user", "content": [{"type": "text", "text": "Read a.rs."}]},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Reading."},
                {"type": "tool_use", "id": "toolu_1", "name": "read", "input": {"path": "a.rs"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "fn main() {}", "is_error": false},
                {"type": "text", "text": "Then stop."}
            ]}
        ])
    );
    for absent in ["tools", "tool_choice", "thinking", "output_config"] {
        assert!(body.get(absent).is_none(), "{absent}");
    }
}

#[test]
fn this_protocols_blocks_go_back_verbatim_and_others_are_left_out() {
    let thinking = json!({"type": "thinking", "thinking": "Hm.", "signature": "c2ln"});
    let request = request(vec![
        message(MessageRole::User, vec![text("Hi.")]),
        message(
            MessageRole::Assistant,
            vec![
                ContentBlock::Opaque {
                    protocol: Protocol::AnthropicMessages,
                    payload: thinking.clone(),
                },
                ContentBlock::Opaque {
                    protocol: Protocol::OpenAiCompatible,
                    payload: json!({"other": true}),
                },
                ContentBlock::ReasoningSummary {
                    text: "Hm.".to_owned(),
                },
                text(""),
                text("Hello."),
            ],
        ),
        // A reply that came to nothing leaves no empty message behind.
        message(MessageRole::Assistant, vec![text("")]),
        message(MessageRole::User, vec![text("Bye.")]),
    ]);
    let body = sent(&request, &plain());
    assert_eq!(
        body["messages"][1],
        json!({"role": "assistant", "content": [thinking, {"type": "text", "text": "Hello."}]})
    );
    assert_eq!(body["messages"].as_array().unwrap().len(), 3);
}

#[test]
fn a_caching_model_gets_a_marker_after_the_stable_prefix_and_at_the_end() {
    let request = request(vec![
        message(MessageRole::User, vec![text("One.")]),
        message(MessageRole::Assistant, vec![text("Two.")]),
        message(MessageRole::User, vec![text("Three.")]),
    ]);
    let body = sent(&request, &capabilities(Reasoning::None, Cache::Breakpoints));
    let marked = json!({"type": "ephemeral"});
    assert_eq!(body["system"][0]["cache_control"], marked);
    assert!(body["system"][1].get("cache_control").is_none());
    assert_eq!(body["messages"][2]["content"][0]["cache_control"], marked);
    let marks = body.to_string().matches("cache_control").count();
    assert_eq!(marks, 2);
    // Without a boundary, the system prompt is marked at its end.
    let mut unbounded = request.clone();
    unbounded.system[0].cache_boundary = false;
    let body = sent(
        &unbounded,
        &capabilities(Reasoning::None, Cache::Breakpoints),
    );
    assert_eq!(body["system"][1]["cache_control"], marked);
    // A model that does not cache gets no marker.
    assert!(
        !sent(&request, &plain())
            .to_string()
            .contains("cache_control")
    );
}

#[test]
fn tools_go_out_with_their_schemas_and_a_choice_only_when_none() {
    let parameters: JsonObject = serde_json::from_value(json!({"type": "object"})).unwrap();
    let mut request = request(vec![message(MessageRole::User, vec![text("Hi.")])]);
    request.tools = vec![ToolSpec {
        name: "read".to_owned(),
        description: "Reads a file.".to_owned(),
        parameters,
    }];
    let body = sent(&request, &plain());
    assert_eq!(
        body["tools"],
        json!([{"name": "read", "description": "Reads a file.", "input_schema": {"type": "object"}}])
    );
    assert!(body.get("tool_choice").is_none());
    request.tool_choice = ToolChoice::None;
    assert_eq!(
        sent(&request, &plain())["tool_choice"],
        json!({"type": "none"})
    );
}

#[test]
fn a_model_told_by_effort_thinks_adaptively_and_keeps_changed_blocks_out() {
    let mut request = request(vec![message(MessageRole::User, vec![text("Hi.")])]);
    let effort = capabilities(Reasoning::Effort, Cache::None);
    let adaptive =
        json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}});
    let body = sent(&request, &effort);
    assert_eq!(body["thinking"], adaptive);
    assert!(body.get("output_config").is_none());
    for (level, name) in [
        (Effort::Low, "low"),
        (Effort::Medium, "medium"),
        (Effort::High, "high"),
        (Effort::Max, "max"),
    ] {
        request.effort = Some(level);
        let body = sent(&request, &effort);
        assert_eq!(body["output_config"], json!({"effort": name}));
        assert_eq!(body["thinking"], adaptive);
        assert_eq!(body["max_tokens"], 8_000);
    }
}

#[test]
fn a_model_told_by_budget_thinks_only_with_an_effort_within_its_cap() {
    let mut request = request(vec![message(MessageRole::User, vec![text("Hi.")])]);
    let budget = capabilities(Reasoning::Budget, Cache::None);
    assert!(sent(&request, &budget).get("thinking").is_none());
    request.effort = Some(Effort::Medium);
    let body = sent(&request, &budget);
    assert_eq!(
        body["thinking"],
        json!({"type": "enabled", "budget_tokens": 8_192})
    );
    assert_eq!(body["max_tokens"], 16_192);
    assert!(body.get("output_config").is_none());
    // Capped by the model's output, and dropped when it no longer fits.
    request.effort = Some(Effort::Max);
    let tight = Capabilities {
        max_output: 40_000,
        ..budget
    };
    assert_eq!(sent(&request, &tight)["max_tokens"], 40_000);
    let tiny = Capabilities {
        max_output: 8_000,
        ..budget
    };
    let body = sent(&request, &tiny);
    assert!(body.get("thinking").is_none());
    assert_eq!(body["max_tokens"], 8_000);
}

#[test]
fn a_body_is_redacted_and_bounded() {
    let mut redactor = Redactor::new();
    redactor.add_key("fixture-secret-0123456789").unwrap();
    let request = request(vec![message(
        MessageRole::User,
        vec![text("The key is fixture-secret-0123456789.")],
    )]);
    let bytes = body(&request, &plain(), &redactor).unwrap();
    assert!(!String::from_utf8(bytes).unwrap().contains("fixture-secret"));
    let over = request_with(&"x".repeat(MAX_REQUEST_BYTES));
    assert_eq!(
        body(&over, &plain(), &Redactor::new()),
        Err(RequestError::Refused(RefusedReason::RequestTooLarge))
    );
}

fn request_with(content: &str) -> ModelRequest {
    request(vec![message(MessageRole::User, vec![text(content)])])
}

#[test]
fn a_users_image_goes_as_a_base64_source_and_can_end_the_cache() {
    let request = request(vec![message(
        MessageRole::User,
        vec![
            text("What is this?"),
            ContentBlock::Image {
                kind: oclank_core::provider::ImageKind::Png,
                data: "iVBORw0K".to_owned(),
            },
        ],
    )]);
    let body = sent(&request, &capabilities(Reasoning::None, Cache::Breakpoints));
    assert_eq!(
        body["messages"][0]["content"][1],
        json!({
            "type": "image",
            "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0K"},
            "cache_control": {"type": "ephemeral"}
        })
    );
}
