use std::time::Duration;

use openclank_core::provider::{
    Cache, Disposition, EndpointId, ImageKind, Limits, ModelId, ModelRef, SystemBlock, Tags,
    ToolSpec,
};
use openclank_core::record::{Seq, SessionId};
use serde_json::{Value, json};

use super::*;

fn capabilities(reasoning: Reasoning) -> Capabilities {
    Capabilities {
        tools: true,
        images: true,
        reasoning,
        cache: Cache::Automatic,
        max_context: 1_000_000,
        max_output: 128_000,
    }
}

fn request(messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "openai".parse::<EndpointId>().unwrap(),
            model: "gpt-6.1-sol".parse::<ModelId>().unwrap(),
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

fn state(payload: Value) -> ContentBlock {
    ContentBlock::Opaque {
        protocol: Protocol::OpenAiResponses,
        payload,
        endpoint: None,
    }
}

fn call(id: &str) -> ContentBlock {
    ContentBlock::ToolUse {
        id: id.to_owned(),
        name: "read".to_owned(),
        disposition: Disposition::Executable,
        args: serde_json::from_value(json!({"path": "a.rs"})).unwrap(),
        display: None,
    }
}

fn sent(request: &ModelRequest, reasoning: Reasoning, summaries: bool) -> Value {
    let bytes = body(
        request,
        &capabilities(reasoning),
        summaries,
        &Redactor::new(),
    )
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn a_conversation_becomes_input_items_with_the_state_of_each_reply_where_it_came() {
    let reasoning =
        json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAA"});
    let conversation = vec![
        message(
            MessageRole::User,
            vec![
                text("Read it."),
                ContentBlock::Image {
                    kind: ImageKind::Png,
                    data: "iVBO".to_owned(),
                },
            ],
        ),
        message(
            MessageRole::Assistant,
            vec![
                ContentBlock::ReasoningSummary {
                    text: "never sent back".to_owned(),
                },
                state(reasoning.clone()),
                state(json!({"type": "message_phase", "phase": "commentary"})),
                text("Reading "),
                text("it."),
                call("c1"),
                call("c2"),
                ContentBlock::Opaque {
                    protocol: Protocol::AnthropicMessages,
                    payload: json!({"type": "thinking"}),
                    endpoint: None,
                },
            ],
        ),
        message(
            MessageRole::Tool,
            vec![
                ContentBlock::ToolResult {
                    tool_use_id: "c1".to_owned(),
                    text: "fn main() {}".to_owned(),
                    is_error: false,
                },
                ContentBlock::ToolResult {
                    tool_use_id: "c2".to_owned(),
                    text: "No such file.".to_owned(),
                    is_error: true,
                },
            ],
        ),
        message(
            MessageRole::Assistant,
            vec![
                state(json!({"type": "message_phase", "phase": "final_answer"})),
                text("Done."),
            ],
        ),
        // A reply made elsewhere has no phase.
        message(MessageRole::Assistant, vec![text("From elsewhere.")]),
    ];
    let body = sent(&request(conversation), Reasoning::None, true);
    assert_eq!(
        body["input"],
        json!([
            {"type": "message", "role": "developer", "content": "Be careful. Be brief."},
            {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "Read it."},
                {"type": "input_image", "image_url": "data:image/png;base64,iVBO"}
            ]},
            reasoning,
            {"type": "message", "role": "assistant", "content": "Reading it.", "phase": "commentary"},
            {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{\"path\":\"a.rs\"}"},
            {"type": "function_call", "call_id": "c2", "name": "read", "arguments": "{\"path\":\"a.rs\"}"},
            {"type": "function_call_output", "call_id": "c1", "output": "fn main() {}"},
            {"type": "function_call_output", "call_id": "c2", "output": "No such file."},
            {"type": "message", "role": "assistant", "content": "Done.", "phase": "final_answer"},
            {"type": "message", "role": "assistant", "content": "From elsewhere."}
        ])
    );
    assert_eq!(body["model"], "gpt-6.1-sol");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_output_tokens"], 8_000);
    for absent in [
        "tools",
        "tool_choice",
        "reasoning",
        "instructions",
        "include",
    ] {
        assert_eq!(body.get(absent), None, "{absent}");
    }
}

#[test]
fn tools_go_without_strict_mode_and_effort_and_summaries_as_the_model_and_endpoint_allow() {
    let mut request = request(vec![message(MessageRole::User, vec![text("Go.")])]);
    request.tools = vec![ToolSpec {
        name: "read".to_owned(),
        description: "Read a file.".to_owned(),
        parameters: serde_json::from_value(json!({"type": "object"})).unwrap(),
    }];
    request.effort = Some(Effort::Max);
    let body = sent(&request, Reasoning::Effort, true);
    assert_eq!(
        body["tools"],
        json!([{"type": "function", "name": "read", "description": "Read a file.",
                "parameters": {"type": "object"}, "strict": false}])
    );
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(
        body["reasoning"],
        json!({"effort": "max", "summary": "auto"})
    );
    // An endpoint that asks for no summaries still sends the effort.
    assert_eq!(
        sent(&request, Reasoning::Effort, false)["reasoning"],
        json!({"effort": "max"})
    );
    request.effort = None;
    request.tool_choice = ToolChoice::None;
    let body = sent(&request, Reasoning::Effort, true);
    assert_eq!(body["reasoning"], json!({"summary": "auto"}));
    assert_eq!(body["tool_choice"], "none");
    assert_eq!(sent(&request, Reasoning::None, true).get("reasoning"), None);
}

#[test]
fn a_key_in_a_body_is_sent_as_the_marker() {
    let key = "hunter2-hunter2";
    let mut redactor = Redactor::new();
    redactor.add_key(key).unwrap();
    let request = request(vec![message(MessageRole::User, vec![text(key)])]);
    let bytes = body(&request, &capabilities(Reasoning::None), true, &redactor).unwrap();
    let written = String::from_utf8(bytes).unwrap();
    assert!(!written.contains(key), "{written}");
}
