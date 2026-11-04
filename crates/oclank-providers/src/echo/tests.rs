use std::task::Waker;
use std::time::Duration;

use oclank_core::provider::{Assembler, Limits, Message, ModelRef, Outcome, Tags, ToolChoice};
use oclank_core::record::{Seq, SessionId};
use oclank_core::redact::Redactor;

use super::*;

fn request(messages: Vec<Message>) -> ModelRequest {
    limited(messages, 1024)
}

fn limited(messages: Vec<Message>, max_output_tokens: u32) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: Echo::ENDPOINT.parse::<EndpointId>().unwrap(),
            model: Echo::MODEL.parse::<ModelId>().unwrap(),
        },
        system: Vec::new(),
        messages,
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        effort: None,
        limits: Limits {
            max_output_tokens,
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

fn said(role: MessageRole, text: &str) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text {
            text: text.to_owned(),
        }],
    }
}

/// Runs the echo's stream through the engine's assembler.
fn assembled(request: ModelRequest, cancel: CancellationToken) -> Outcome {
    let echo = Echo::new().unwrap();
    let redactor = Redactor::new();
    let mut assembler = Assembler::new(&redactor);
    let mut stream = echo.stream(request, cancel);
    let mut cx = Context::from_waker(Waker::noop());
    while let Poll::Ready(Some(item)) = stream.as_mut().poll_next(&mut cx) {
        drop(assembler.push(item));
    }
    assembler.finish()
}

#[test]
fn it_answers_with_the_last_user_message_and_reports_its_usage() {
    let messages = vec![
        said(MessageRole::User, "first"),
        said(MessageRole::Assistant, "first"),
        said(MessageRole::User, "say this back"),
    ];
    let Outcome::Done { completion, .. } = assembled(request(messages), CancellationToken::new())
    else {
        panic!("the echo failed");
    };
    assert_eq!(
        completion.content,
        [ContentBlock::Text {
            text: "say this back".to_owned()
        }]
    );
    assert_eq!(completion.stop, Some(StopReason::End));
    assert!(completion.usage().reported);
    // 23 bytes of messages and 13 of answer, four bytes a token, rounded up.
    assert_eq!(
        (completion.usage().input, completion.usage().output),
        (6, 4)
    );
}

#[test]
fn a_cancelled_echo_fails_as_cancelled() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let outcome = assembled(request(vec![said(MessageRole::User, "hi")]), cancel);
    assert!(matches!(
        outcome,
        Outcome::Failed {
            error: ProviderError::Cancelled { .. },
            ..
        }
    ));
}

#[test]
fn it_is_free() {
    let prices = Echo::prices();
    assert_eq!(prices.input, Money::ZERO);
    assert_eq!(prices.output, Money::ZERO);
}

#[test]
fn it_stops_at_the_output_limit_at_a_character_boundary() {
    // Two tokens are eight bytes, which would split the `é`.
    let said_text = "abcdefgé!";
    let outcome = assembled(
        limited(vec![said(MessageRole::User, said_text)], 2),
        CancellationToken::new(),
    );
    let Outcome::Done { completion, .. } = outcome else {
        panic!("the echo failed");
    };
    assert_eq!(
        completion.content,
        [ContentBlock::Text {
            text: "abcdefg".to_owned()
        }]
    );
    assert_eq!(completion.stop, Some(StopReason::MaxTokens));
    assert_eq!(completion.usage().output, 2);
}
