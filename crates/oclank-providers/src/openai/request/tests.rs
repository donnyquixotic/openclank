use std::time::Duration;

use oclank_core::provider::{
    Disposition, EndpointId, Limits, ModelId, ModelRef, SystemBlock, Tags, ToolSpec,
};
use oclank_core::record::{Seq, SessionId};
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
    let bytes = body(request, dialect, 1000, &Redactor::new()).unwrap();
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
        (ToolChoice::Required, json!("required")),
        (
            ToolChoice::Named("read".to_owned()),
            json!({"type": "function", "function": {"name": "read"}}),
        ),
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
            reasoning_delta_field: super::super::ReasoningField::None,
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
fn a_body_past_its_bound_is_refused_before_it_is_whole() {
    let fits = "x".repeat(MAX_REQUEST_BYTES - 400);
    let request_fits = request(vec![message(MessageRole::User, vec![text(&fits)])]);
    assert!(body(&request_fits, Dialect::default(), 1000, &Redactor::new()).is_ok());
    let over = "x".repeat(MAX_REQUEST_BYTES);
    let request_over = request(vec![message(MessageRole::User, vec![text(&over)])]);
    assert_eq!(
        body(&request_over, Dialect::default(), 1000, &Redactor::new()),
        Err(RequestError::Refused(RefusedReason::RequestTooLarge))
    );
}

#[test]
fn a_body_carrying_a_credential_in_either_form_is_refused() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("hunter2-hunter2").unwrap();
    let refused = Err(RequestError::Refused(RefusedReason::CredentialInRequest));
    let plain = request(vec![message(
        MessageRole::User,
        vec![text("hunter2-hunter2")],
    )]);
    assert_eq!(body(&plain, Dialect::default(), 1000, &redactor), refused);
    // A quote inside the value is escaped on the wire, which splits it as
    // held; the decoded form still shows it.
    redactor.add_known_value("quote\"d-secret-value").unwrap();
    let escaped = request(vec![message(
        MessageRole::User,
        vec![text("quote\"d-secret-value")],
    )]);
    assert_eq!(body(&escaped, Dialect::default(), 1000, &redactor), refused);
    // Inside a call's arguments the value is escaped twice in the body.
    let call = ContentBlock::ToolUse {
        id: "c1".to_owned(),
        name: "write".to_owned(),
        disposition: Disposition::Executable,
        args: serde_json::from_value(json!({"x": "quote\"d-secret-value"})).unwrap(),
        display: None,
    };
    let in_arguments = request(vec![message(MessageRole::Assistant, vec![call])]);
    assert_eq!(
        body(&in_arguments, Dialect::default(), 1000, &redactor),
        refused
    );
    let clean = request(vec![message(MessageRole::User, vec![text("hello")])]);
    assert!(body(&clean, Dialect::default(), 1000, &redactor).is_ok());
}

#[test]
fn an_image_is_refused_as_unsupported() {
    let image = ContentBlock::Image {
        media_type: "image/png".to_owned(),
        payload: serde_json::from_value(
            json!({"payload": "5-image-0", "bytes": 1, "hash": "a".repeat(64)}),
        )
        .unwrap(),
        hash: serde_json::from_value(json!("a".repeat(64))).unwrap(),
        bytes: 1,
    };
    let request = request(vec![message(MessageRole::User, vec![image])]);
    assert!(matches!(
        body(&request, Dialect::default(), 1000, &Redactor::new()),
        Err(RequestError::Unsupported(_))
    ));
}

#[test]
fn parts_too_large_for_any_body_are_refused_before_they_are_built() {
    let too_large = Err(RequestError::Refused(RefusedReason::RequestTooLarge));
    let half = "x".repeat(MAX_REQUEST_BYTES / 2 + 1);
    let call = |id: &str| ContentBlock::ToolUse {
        id: id.to_owned(),
        name: "write".to_owned(),
        disposition: Disposition::Executable,
        args: serde_json::from_value(json!({ "text": half })).unwrap(),
        display: None,
    };
    let two_calls = request(vec![message(
        MessageRole::Assistant,
        vec![call("a"), call("b")],
    )]);
    assert_eq!(
        body(&two_calls, Dialect::default(), 1000, &Redactor::new()),
        too_large
    );
    let two_texts = request(vec![message(
        MessageRole::Assistant,
        vec![text(&half), text(&half)],
    )]);
    assert_eq!(
        body(&two_texts, Dialect::default(), 1000, &Redactor::new()),
        too_large
    );
    let mut long_system = request(Vec::new());
    long_system.system[0].text = "x".repeat(MAX_REQUEST_BYTES + 1);
    assert_eq!(
        body(&long_system, Dialect::default(), 1000, &Redactor::new()),
        too_large
    );
}

#[test]
fn the_budget_refuses_what_it_cannot_hold_before_it_is_built() {
    let mut budget = Budget { left: 10 };
    budget.take(4).unwrap();
    assert_eq!(budget.left, 6);
    assert_eq!(
        budget.take(7),
        Err(RequestError::Refused(RefusedReason::RequestTooLarge))
    );
    let args: JsonObject = serde_json::from_value(json!({"k": "v"})).unwrap();
    let mut budget = Budget { left: 9 };
    assert_eq!(budget.arguments(&args).unwrap(), r#"{"k":"v"}"#);
    assert_eq!(budget.left, 0);
    let mut budget = Budget { left: 8 };
    assert_eq!(
        budget.arguments(&args),
        Err(RequestError::Refused(RefusedReason::RequestTooLarge))
    );
}
