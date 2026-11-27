use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::record::{Money, RecordBody, Seq, Writer};
use crate::redact::Redactor;
use crate::scratch::Scratch;

fn session() -> SessionId {
    serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap()
}

fn event(kind: EventKind) -> Event {
    Event {
        session: session(),
        kind,
    }
}

fn appended() -> Appended {
    let sessions = Scratch::new();
    let mut writer = Writer::create(&sessions, Arc::new(Redactor::new())).unwrap();
    writer.append(RecordBody::Resumed).unwrap()
}

#[test]
fn a_record_event_prints_the_line_the_file_holds() {
    let appended = appended();
    let line = appended.line.clone();
    let event = event(EventKind::Record(Box::new(appended)));
    assert!(event.is_record());
    assert_eq!(event.json_line().unwrap(), line);
}

fn transients() -> [Event; 5] {
    [
        event(EventKind::TextDelta {
            op: Seq(4),
            attempt: 1,
            text: "Hello, ".to_owned(),
        }),
        event(EventKind::ReasoningDelta {
            op: Seq(4),
            attempt: 2,
            text: "thinking".to_owned(),
        }),
        event(EventKind::Meter(Spending {
            usd: "0.0125".parse::<Money>().unwrap(),
            unpriced: false,
        })),
        event(EventKind::Change {
            op: Seq(9),
            display: "edit src/lib.rs\n-a\n+b\n".to_owned(),
        }),
        event(EventKind::Context(ContextUse {
            tokens: 12_000,
            window: 200_000,
        })),
    ]
}

#[test]
fn transient_events_have_a_pinned_shape() {
    let lines: Vec<String> = transients()
        .iter()
        .map(|event| event.json_line().unwrap().into_owned())
        .collect();
    insta::assert_snapshot!(lines.join("\n"));
}

#[test]
fn no_transient_event_reads_as_a_record() {
    for event in transients() {
        assert!(!event.is_record());
        let line = event.json_line().unwrap();
        let error = serde_json::from_str::<RecordBody>(&line).unwrap_err();
        assert!(error.to_string().contains("unknown variant"), "{error}");
    }
}

#[test]
fn the_permissions_listing_is_transient() {
    let listing = Permissions {
        mode: PermissionMode::Ask,
        rules: vec![ListedRule {
            decision: Decision::Allow,
            rule: "cargo test".to_owned(),
            source: Some("/work/config/rules.toml".to_owned()),
        }],
        problems: vec![],
        switches: vec![],
    };
    let event = event(EventKind::Permissions(listing));
    assert!(!event.is_record());
    let line = event.json_line().unwrap();
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        value,
        json!({"type": "permissions", "session": session(),
        "permissions": {"mode": "ask", "problems": [], "rules": [{"decision": "allow",
        "rule": "cargo test", "source": "/work/config/rules.toml"}], "switches": []}})
    );
    assert!(serde_json::from_str::<RecordBody>(&line).is_err());
}
