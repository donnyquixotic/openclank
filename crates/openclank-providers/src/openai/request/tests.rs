use std::time::Duration;

use openclank_core::provider::{
    Disposition, EndpointId, Limits, ModelId, ModelRef, SystemBlock, Tags, ToolSpec,
};
use openclank_core::record::{Seq, SessionId};
use serde_json::{Value, json};

use super::*;

fn request(messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "openrouter".parse::<EndpointId>().unwrap(),
            model: "vendor/model".parse::<ModelId>().unwrap(),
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
            max_output_tokens: 1000,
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

fn message(role: MessageRole, content: Vec<ContentBlock>) -> Message {
    Message { role, content }
}

fn text(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_owned(),
    }
}

fn json_body(request: &ModelRequest, dialect: Dialect) -> Value {
    let bytes = body(request, dialect, Cache::Automatic, &Redactor::new()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn a_conversation_becomes_system_user_assistant_and_tool_messages() {
    let conversation = vec![
        message(MessageRole::User, vec![text("Read it."), text("Twice.")]),
        message(
            MessageRole::Assistant,
            vec![
                ContentBlock::ReasoningSummary {
                    text: "never sent back".to_owned(),
                },
                text("Reading."),
                ContentBlock::ToolUse {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    disposition: Disposition::Executable,
                    args: serde_json::from_value(json!({"path": "a.rs"})).unwrap(),
                    display: None,
                },
            ],
        ),
        message(
            MessageRole::Tool,
            vec![ContentBlock::ToolResult {
                tool_use_id: "c1".to_owned(),
                text: "fn main() {}".to_owned(),
                is_error: false,
            }],
        ),
        message(
            MessageRole::Assistant,
            vec![ContentBlock::ToolUse {
                id: "c2".to_owned(),
                name: "read".to_owned(),
                disposition: Disposition::Executable,
                args: JsonObject::new(),
                display: None,
            }],
        ),
    ];
    let body = json_body(&request(conversation), Dialect::default());
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": "Be careful. Be brief."},
            {"role": "user", "content": [
                {"type": "text", "text": "Read it."},
                {"type": "text", "text": "Twice."}
            ]},
            {"role": "assistant", "content": "Reading.", "tool_calls": [
                {"id": "c1", "type": "function",
                 "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}}
            ]},
            {"role": "tool", "content": "fn main() {}", "tool_call_id": "c1"},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "c2", "type": "function", "function": {"name": "read", "arguments": "{}"}}
            ]}
        ])
    );
    assert_eq!(body["model"], "vendor/model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 1000);
    for absent in [
        "tools",
        "tool_choice",
        "stream_options",
        "max_completion_tokens",
        "reasoning_effort",
        "reasoning",
        "n",
    ] {
        assert_eq!(body.get(absent), None, "{absent}");
    }
}

#[test]
fn tools_and_the_choice_are_sent_only_with_tools() {
    let mut request = request(vec![message(MessageRole::User, vec![text("Go.")])]);
    request.tools = vec![ToolSpec {
        name: "read".to_owned(),
        description: "Reads a file.".to_owned(),
        parameters: serde_json::from_value(json!({"type": "object"})).unwrap(),
    }];
    let tool = json!([{"type": "function", "function": {
        "name": "read", "description": "Reads a file.", "parameters": {"type": "object"}}}]);
    for (choice, wire) in [
        (ToolChoice::Auto, json!("auto")),
        (ToolChoice::None, json!("none")),
    ] {
        request.tool_choice = choice;
        let body = json_body(&request, Dialect::default());
        assert_eq!(body["tools"], tool);
        assert_eq!(body["tool_choice"], wire);
    }
}

#[test]
fn the_dialect_decides_the_limit_usage_and_reasoning_fields() {
    let mut request = request(vec![message(MessageRole::User, vec![text("Go.")])]);
    request.effort = Some(Effort::Max);
    let body = json_body(
        &request,
        Dialect {
            reasoning_param: ReasoningParam::ReasoningEffort,
            usage_include: true,
            max_completion_tokens: true,
            reasoning_delta_field: ReasoningField::None,
        },
    );
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    assert_eq!(body["max_completion_tokens"], 1000);
    assert_eq!(body.get("max_tokens"), None);
    request.effort = Some(Effort::Low);
    let body = json_body(
        &request,
        Dialect {
            reasoning_param: ReasoningParam::ReasoningObject,
            ..Dialect::default()
        },
    );
    assert_eq!(body["reasoning"], json!({"effort": "low"}));
    assert_eq!(body.get("reasoning_effort"), None);
}

#[test]
fn a_key_in_a_body_is_sent_as_the_marker() {
    let mut redactor = Redactor::new();
    redactor.add_key("hunter2-hunter2").unwrap();
    let call = ContentBlock::ToolUse {
        id: "c1".to_owned(),
        name: "write".to_owned(),
        disposition: Disposition::Executable,
        args: serde_json::from_value(json!({"x": "a hunter2-hunter2 b"})).unwrap(),
        display: None,
    };
    let request = request(vec![
        message(MessageRole::User, vec![text("the key is hunter2-hunter2")]),
        message(MessageRole::Assistant, vec![call]),
    ]);
    let bytes = body(&request, Dialect::default(), Cache::Automatic, &redactor).unwrap();
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        sent["messages"][1]["content"],
        "the key is [REDACTED:credential]"
    );
    assert_eq!(
        sent["messages"][2]["tool_calls"][0]["function"]["arguments"],
        r#"{"x":"a [REDACTED:credential] b"}"#
    );
}

#[test]
fn a_model_whose_endpoint_caches_when_asked_gets_the_one_marker() {
    let request = request(vec![message(MessageRole::User, vec![text("hi")])]);
    let sent = |cache| {
        let bytes = body(&request, Dialect::default(), cache, &Redactor::new()).unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    assert_eq!(
        sent(Cache::Requested)["cache_control"],
        serde_json::json!({ "type": "ephemeral" })
    );
    for cache in [Cache::Automatic, Cache::None] {
        assert!(sent(cache).get("cache_control").is_none(), "{cache:?}");
    }
}

#[test]
fn a_users_image_goes_as_a_data_url_beside_the_text() {
    let request = request(vec![message(
        MessageRole::User,
        vec![
            text("What is this?"),
            ContentBlock::Image {
                kind: openclank_core::provider::ImageKind::Jpeg,
                data: "/9j/4AAQ".to_owned(),
            },
        ],
    )]);
    let bytes = body(&request, Dialect::default(), Cache::None, &Redactor::new()).unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        body["messages"][1]["content"],
        json!([
            {"type": "text", "text": "What is this?"},
            {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,/9j/4AAQ"}}
        ])
    );
}

#[test]
fn state_goes_back_with_its_reply_and_reasoning_content_is_never_missing_where_it_is_read() {
    let call = |id: &str| ContentBlock::ToolUse {
        id: id.to_owned(),
        name: "read".to_owned(),
        disposition: Disposition::Executable,
        args: JsonObject::new(),
        display: None,
    };
    let signature = json!({"google": {"thought_signature": "c2ln"}});
    let conversation = vec![
        message(MessageRole::User, vec![text("Read it.")]),
        message(
            MessageRole::Assistant,
            vec![
                call("c1"),
                call("c2"),
                ContentBlock::Opaque {
                    protocol: Protocol::OpenAiCompatible,
                    payload: json!({"reasoning_content": "Look first.", "extra_content": {"c1": signature}}),
                    endpoint: None,
                },
            ],
        ),
        message(
            MessageRole::Assistant,
            vec![
                text("Made elsewhere."),
                ContentBlock::Opaque {
                    protocol: Protocol::AnthropicMessages,
                    payload: json!({"type": "thinking"}),
                    endpoint: None,
                },
            ],
        ),
    ];
    let reads_content = Dialect {
        reasoning_delta_field: ReasoningField::ReasoningContent,
        ..Dialect::default()
    };
    let body = json_body(&request(conversation.clone()), reads_content);
    assert_eq!(
        body["messages"][2],
        json!({"role": "assistant", "content": null, "reasoning_content": "Look first.", "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "read", "arguments": "{}"}, "extra_content": signature},
            {"id": "c2", "type": "function", "function": {"name": "read", "arguments": "{}"}}
        ]})
    );
    assert_eq!(
        body["messages"][3],
        json!({"role": "assistant", "content": "Made elsewhere.", "reasoning_content": ""})
    );
    assert_eq!(body["messages"][1].get("reasoning_content"), None);
    let body = json_body(&request(conversation), Dialect::default());
    assert_eq!(body["messages"][2]["reasoning_content"], "Look first.");
    assert_eq!(body["messages"][3].get("reasoning_content"), None);
}
