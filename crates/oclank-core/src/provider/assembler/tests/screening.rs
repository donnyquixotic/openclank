//! What screening must catch: identities hidden by their replacement,
//! credentials behind escapes, adapter errors, and an opaque refusal that a
//! later failure must not lose.

use super::*;

const SECRET: &str = "hunter2-hunter2";

fn knowing(value: &str) -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_known_value(value).unwrap();
    redactor
}

fn named(index: u32, id: &str, name: &str) -> StreamEvent {
    StreamEvent::ToolCallStart {
        index,
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

#[test]
fn a_screened_call_sharing_an_id_still_rejects_the_other_in_either_order() {
    let redactor = Redactor::new();
    let long = "n".repeat(300);
    let orders = [
        [named(0, "a", "shell"), named(1, "a", &long)],
        [named(0, "a", &long), named(1, "a", "shell")],
    ];
    for order in orders {
        let [first, second] = order;
        let mut events = vec![
            started(),
            first,
            args(0, "{}"),
            end(0),
            second,
            args(1, "{}"),
            end(1),
        ];
        events.extend(tail(StopReason::ToolUse));
        let completion = done(run(&redactor, events).1);
        let found: Vec<Disposition> = calls(&completion).into_iter().map(|c| c.1).collect();
        assert_eq!(
            found
                .iter()
                .filter(|d| **d == Disposition::Executable)
                .count(),
            0,
            "{found:?}"
        );
        assert!(found.contains(&Disposition::NotExecutable(RejectReason::Duplicate)));
    }
}

#[test]
fn a_credential_behind_a_json_escape_is_found_in_arguments_and_kept_from_displays() {
    let redactor = knowing(SECRET);
    let escaped = "\\u0068unter2-hunter2";
    let mut events = vec![
        started(),
        call(0, "a"),
        args(0, &format!("{{\"x\":\"{escaped}\"}}")),
        end(0),
        call(1, "b"),
        args(1, &format!("{{\"x\":\"{escaped}\"")),
        end(1),
    ];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let found: Vec<Disposition> = calls(&completion).into_iter().map(|c| c.1).collect();
    assert_eq!(
        found,
        [
            Disposition::NotExecutable(RejectReason::Credential),
            Disposition::NotExecutable(RejectReason::Credential),
        ]
    );
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(!line.contains("2-hunter2"), "{line}");
}

#[test]
fn an_opaque_credential_hidden_by_serialization_is_found() {
    let secret = "quote\"d-secret-value";
    let redactor = knowing(secret);
    let mut events = vec![
        started(),
        StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: json!({"signature": secret}),
        }),
    ];
    events.extend(tail(StopReason::End));
    let Outcome::Done {
        completion,
        opaque_refused,
        ..
    } = run(&redactor, events).1
    else {
        panic!("done");
    };
    assert!(opaque_refused);
    assert_eq!(completion.content, []);
}

#[test]
fn an_opaque_refusal_survives_a_later_failure() {
    let redactor = knowing(SECRET);
    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Ok(StreamEvent::Opaque(ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!({"signature": SECRET}),
    }))));
    drop(assembler.push(Err(ProviderError::Transport {
        reason: "reset".to_owned(),
        usage: UsageSeen::default(),
    })));
    let Outcome::Failed {
        partial,
        opaque_refused,
        ..
    } = assembler.finish()
    else {
        panic!("failed");
    };
    assert!(opaque_refused, "the turn still ends for it");
    assert!(partial.is_none());
}

#[test]
fn an_adapter_error_takes_the_assemblers_usage_and_loses_its_secrets() {
    let redactor = knowing(SECRET);
    let claimed = UsageSeen {
        final_usage: Some(usage(99, 99)),
        progress: None,
    };
    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Err(ProviderError::Transport {
        reason: format!("reset by {SECRET}"),
        usage: claimed,
    })));
    let (_, error) = failed(assembler.finish());
    assert!(
        !error.usage().settled().reported,
        "no final usage was accepted"
    );
    let shown = format!("{error} {error:?}");
    assert!(!shown.contains(SECRET), "{shown}");

    let mut assembler = Assembler::new(&redactor);
    let mut events = vec![started(), text("t")];
    events.extend(tail(StopReason::End).into_iter().take(2));
    for event in events {
        drop(assembler.push(Ok(event)));
    }
    drop(assembler.push(Err(ProviderError::Status {
        code: 500,
        retry_after: None,
        body_excerpt: SECRET.to_owned(),
        usage: UsageSeen::default(),
    })));
    let (_, error) = failed(assembler.finish());
    assert_eq!(
        error.usage().settled().input,
        10,
        "the accepted final usage counts"
    );
    assert!(!format!("{error:?}").contains(SECRET));
}

#[test]
fn a_capped_serialization_stops_at_its_cap() {
    let block = ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!("p".repeat(1000)),
    };
    let full = serde_json::to_string(&block).unwrap();
    assert_eq!(
        screen::serialized_within(&block, full.len()),
        Some(full.clone())
    );
    assert_eq!(screen::serialized_within(&block, full.len() - 1), None);
}

/// The content of a completion built from one call with `raw` arguments.
fn one_call(redactor: &Redactor, raw: &str) -> Completion {
    let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    done(run(redactor, events).1)
}

#[test]
fn an_escaped_key_cannot_split_an_assignment_pattern() {
    let redactor = Redactor::new();
    let completion = one_call(&redactor, "{\"api\\u005fkey\":\"abcdefghijklmnop\"}");
    assert_eq!(
        calls(&completion)[0].1,
        Disposition::NotExecutable(RejectReason::Credential)
    );
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(!line.contains("abcdefghijklmnop"), "{line}");
}

#[test]
fn a_rejected_display_withholds_what_either_form_shows() {
    let redactor = Redactor::new();
    let completion = one_call(&redactor, "{\"token\":\"abc\\\"def!ghi\\\"jkl!mno\"}");
    assert_ne!(calls(&completion)[0].1, Disposition::Executable);
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(
        !line.contains("jkl!mno") && !line.contains("def!ghi"),
        "{line}"
    );
}

#[test]
fn a_known_value_behind_a_surrogate_pair_is_found_and_withheld() {
    let redactor = knowing("hunter\u{1F600}hunter");
    for raw in [
        "{\"x\":\"hunter\\ud83d\\ude00hunter\"}",
        "{\"x\":\"hunter\\ud83d\\ude00hunter\"",
    ] {
        let completion = one_call(&redactor, raw);
        assert_eq!(
            calls(&completion)[0].1,
            Disposition::NotExecutable(RejectReason::Credential),
            "{raw}"
        );
        let line = serde_json::to_string(&completion.content).unwrap();
        assert!(
            !line.contains("hunter\\\\ud83d") && !line.contains("ude00hunter"),
            "{line}"
        );
    }
}

#[test]
fn an_error_excerpt_with_an_encoded_credential_is_withheld() {
    let redactor = knowing("quote\"d-secret-value");
    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Err(ProviderError::Status {
        code: 400,
        retry_after: None,
        body_excerpt: "{\"message\":\"quote\\\"d-secret-value\"}".to_owned(),
        usage: UsageSeen::default(),
    })));
    let (_, error) = failed(assembler.finish());
    let shown = format!("{error} {error:?}");
    assert!(!shown.contains("d-secret-value"), "{shown}");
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
    assert_eq!(screen::serialized_within(&counted, 64), None);
    assert!(
        counted.0.get() < 20,
        "stopped after {} items",
        counted.0.get()
    );
}

#[test]
fn an_error_excerpt_is_withheld_whole_rather_than_redacted_short() {
    let redactor = knowing("abcdefgh");
    let mut assembler = Assembler::new(&redactor);
    drop(assembler.push(Ok(started())));
    drop(assembler.push(Err(ProviderError::Status {
        code: 400,
        retry_after: None,
        body_excerpt: "{\"api\\u005fkey\":\"abcdefghijklmnop\"}".to_owned(),
        usage: UsageSeen::default(),
    })));
    let (_, error) = failed(assembler.finish());
    let ProviderError::Status { body_excerpt, .. } = error else {
        panic!("the status error");
    };
    assert_eq!(body_excerpt, "[withheld: it carried a credential]");
}

#[test]
fn escaped_credentials_in_provider_metadata_are_screened() {
    let redactor = knowing(SECRET);
    let escaped = "\\u0068unter2-hunter2";
    let mut events = vec![
        StreamEvent::Started {
            response_id: Some(escaped.to_owned()),
        },
        named(0, escaped, "shell"),
        args(0, "{}"),
        end(0),
        named(1, "b", escaped),
        args(1, "{}"),
        end(1),
    ];
    events.extend(tail(StopReason::Other(format!("stop {escaped}"))));
    let completion = done(run(&redactor, events).1);
    assert_eq!(completion.response_id, None);
    let found: Vec<(String, Disposition)> =
        calls(&completion).into_iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(
        found,
        [
            (
                "rejected-0".to_owned(),
                Disposition::NotExecutable(RejectReason::Credential)
            ),
            (
                "rejected-1".to_owned(),
                Disposition::NotExecutable(RejectReason::Credential)
            ),
        ]
    );
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(!line.contains("2-hunter2"), "{line}");
    assert_eq!(
        completion.stop,
        Some(StopReason::Other(
            "[withheld: it carried a credential]".to_owned()
        ))
    );
}

/// A JSON string whose parsed value is itself an escape spelling the secret.
const DOUBLY: &str = "\\\\u0068unter2-hunter2";

#[test]
fn an_escape_inside_a_parsed_argument_string_or_key_rejects_the_call() {
    let redactor = knowing(SECRET);
    for raw in [
        format!("{{\"x\":\"{DOUBLY}\"}}"),
        format!("{{\"{DOUBLY}\":1}}"),
    ] {
        let completion = one_call(&redactor, &raw);
        assert_eq!(
            calls(&completion)[0].1,
            Disposition::NotExecutable(RejectReason::Credential),
            "{raw}"
        );
        let line = serde_json::to_string(&completion.content).unwrap();
        assert!(
            line.contains("[withheld: it carried a credential]"),
            "{line}"
        );
        assert!(!line.contains("0068"), "{line}");
    }
}

#[test]
fn a_duplicate_call_display_withholds_an_escape_inside_its_strings() {
    let redactor = knowing(SECRET);
    let raw = format!("{{\"x\":\"{DOUBLY}\"}}");
    let mut events = vec![
        started(),
        call(0, "a"),
        args(0, "{}"),
        end(0),
        call(0, "b"),
        args(0, &raw),
        end(0),
    ];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let line = serde_json::to_string(&completion.content).unwrap();
    assert!(!line.contains("0068"), "{line}");
}

#[test]
fn an_escape_inside_an_opaque_string_or_key_refuses_the_block() {
    let redactor = knowing(SECRET);
    let inner = "\\u0068unter2-hunter2";
    for payload in [json!({"signature": inner}), json!({ inner: 1 })] {
        let mut events = vec![
            started(),
            StreamEvent::Opaque(ContentBlock::Opaque {
                protocol: Protocol::AnthropicMessages,
                payload,
            }),
        ];
        events.extend(tail(StopReason::End));
        let Outcome::Done {
            completion,
            opaque_refused,
            ..
        } = run(&redactor, events).1
        else {
            panic!("done");
        };
        assert!(opaque_refused);
        assert_eq!(completion.content, []);
    }
}

/// An adapter error carrying `text` in each field that holds text.
fn errors_carrying(text: &str) -> [ProviderError; 3] {
    [
        ProviderError::Transport {
            reason: text.to_owned(),
            usage: UsageSeen::default(),
        },
        ProviderError::Unsupported {
            capability: text.to_owned(),
        },
        ProviderError::Status {
            code: 400,
            retry_after: None,
            body_excerpt: text.to_owned(),
            usage: UsageSeen::default(),
        },
    ]
}

fn error_text(error: &ProviderError) -> &str {
    match error {
        ProviderError::Transport { reason, .. } => reason,
        ProviderError::Unsupported { capability } => capability,
        ProviderError::Status { body_excerpt, .. } => body_excerpt,
        other => panic!("no text field: {other:?}"),
    }
}

#[test]
fn every_error_text_field_withholds_every_checked_form() {
    let redactor = knowing(SECRET);
    let carrying = [
        "\\u0068unter2-hunter2".to_owned(),
        "{\"\\u0068unter2-hunter2\":1}".to_owned(),
        "{\"x\":\"\\\\u0068unter2-hunter2\"}".to_owned(),
        KEY.to_owned(),
    ];
    for text in &carrying {
        for error in errors_carrying(text) {
            let mut assembler = Assembler::new(&redactor);
            drop(assembler.push(Ok(started())));
            drop(assembler.push(Err(error)));
            let (_, screened) = failed(assembler.finish());
            assert_eq!(
                error_text(&screened),
                "[withheld: it carried a credential]",
                "{text}"
            );
            let shown = format!("{screened} {screened:?}");
            assert!(
                !shown.contains("2-hunter2") && !shown.contains("abc"),
                "{shown}"
            );
        }
    }
}
