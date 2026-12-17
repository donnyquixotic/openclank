//! What the assembler keeps of a failed stream's usage, and of provider state.

use super::*;
use crate::provider::Protocol;

#[test]
fn an_adapter_error_takes_the_assemblers_usage() {
    let redactor = Redactor::new();
    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Err(ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen(Some(usage(99, 99))),
    })));
    let (_, error) = failed(assembler.finish());
    assert_eq!(error.usage(), UsageSeen::default(), "no usage was accepted");

    let mut assembler = Assembler::new(&redactor);
    let mut events = vec![started(), text("t")];
    events.extend(tail(StopReason::End).into_iter().take(2));
    for event in events {
        drop(assembler.push(Ok(event)));
    }
    drop(assembler.push(Err(ProviderError::Status {
        code: 500,
        retry_after: None,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    })));
    let (_, error) = failed(assembler.finish());
    assert_eq!(error.usage().usage().input, 10, "the accepted usage counts");
}

#[test]
fn provider_state_is_kept_as_it_arrived() {
    let redactor = Redactor::new();
    let state = ContentBlock::Opaque {
        protocol: Protocol::OpenAiCompatible,
        payload: json!({"signature": "abc\\u0064ef"}),
        endpoint: None,
    };
    let mut events = vec![started(), StreamEvent::Opaque(state.clone())];
    events.extend(tail(StopReason::End));
    assert_eq!(done(run(&redactor, events).1).content, [state]);
}
