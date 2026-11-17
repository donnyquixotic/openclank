//! The bound on serialized provider state: a serialization stops at its cap.

use super::*;

#[test]
fn a_capped_serialization_stops_at_its_cap() {
    let block = ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!("p".repeat(1000)),
    };
    let full = serde_json::to_string(&block).unwrap();
    assert_eq!(
        super::super::bound::serialized_within(&block, full.len()),
        Some(full.clone())
    );
    assert_eq!(
        super::super::bound::serialized_within(&block, full.len() - 1),
        None
    );
}

/// Serializes as a long sequence and counts the items it produced.
struct Counted(std::cell::Cell<usize>);

impl serde::Serialize for Counted {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(10_000))?;
        for _ in 0..10_000 {
            self.0.set(self.0.get() + 1);
            seq.serialize_element("item")?;
        }
        seq.end()
    }
}

#[test]
fn a_capped_serialization_stops_as_soon_as_it_passes_its_cap() {
    let counted = Counted(std::cell::Cell::new(0));
    assert_eq!(super::super::bound::serialized_within(&counted, 64), None);
    assert!(
        counted.0.get() < 20,
        "stopped after {} items",
        counted.0.get()
    );
}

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
    };
    let mut events = vec![started(), StreamEvent::Opaque(state.clone())];
    events.extend(tail(StopReason::End));
    assert_eq!(done(run(&redactor, events).1).content, [state]);
}
