use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::record::sim::SimFs;
use crate::record::{Layout, Money, NewSession, RecordBody, Seq, Title, Writer};
use crate::redact::Redactor;

fn session() -> SessionId {
    serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap()
}

fn event(kind: EventKind) -> Event {
    Event {
        session: session(),
        depth: 1,
        kind,
    }
}

fn appended() -> Appended {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    let mut writer = Writer::create(
        Arc::new(fs),
        Arc::new(Redactor::new()),
        Layout::new(PathBuf::from("/data/sessions/s")),
        NewSession {
            id: session(),
            repository: "/work/proj".to_owned(),
            worktree: "/work/proj".to_owned(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    writer
        .append(RecordBody::Title(Title {
            text: "Fix the parser".to_owned(),
        }))
        .unwrap()
}

#[test]
fn a_record_event_prints_the_line_the_file_holds() {
    let appended = appended();
    let line = appended.line.clone();
    let event = event(EventKind::Record(Box::new(appended)));
    assert!(event.is_record());
    assert_eq!(event.json_line().unwrap(), line);
}

fn transients() -> [Event; 4] {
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
        event(EventKind::Meter(Cost {
            charged: "0.0125".parse::<Money>().unwrap(),
            uncertain: Money::ZERO,
        })),
        event(EventKind::Change {
            op: Seq(9),
            display: "edit src/lib.rs\n-a\n+b\n".to_owned(),
        }),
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
fn permission_progress_is_transient_and_keeps_its_exact_question_token() {
    for (progress, expected) in [
        (
            PermissionEvent::CommandHandled,
            json!({"state": "command_handled"}),
        ),
        (PermissionEvent::Loading, json!({"state": "loading"})),
        (
            PermissionEvent::Question {
                id: PermissionPromptId(37),
                display: "Current and Project".to_owned(),
            },
            json!({"state": "question", "id": 37, "display": "Current and Project"}),
        ),
        (
            PermissionEvent::Applied {
                mode: PermissionMode::Ask,
                max_mode: PermissionMode::AutoEdit,
                diagnostics: vec!["ignored unknown key".to_owned()],
            },
            json!({"state": "applied", "mode": "ask", "max_mode": "auto-edit",
            "diagnostics": ["ignored unknown key"]}),
        ),
        (
            PermissionEvent::Stopped {
                message: "retained".to_owned(),
            },
            json!({"state": "stopped", "message": "retained"}),
        ),
    ] {
        let event = event(EventKind::Permissions(progress));
        assert!(!event.is_record());
        let line = event.json_line().unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value,
            json!({"type": "permissions", "session": session(),
            "depth": 1, "event": expected})
        );
        assert!(serde_json::from_str::<RecordBody>(&line).is_err());
    }
}
