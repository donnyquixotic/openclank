use super::*;
use crate::App;
use crate::testing::{OP, record};
use oclank_core::record::{
    AppliedSandbox, ContentHash, EngineOrigin, Origin, OwnershipSettled, PayloadKey, PayloadRef,
    ProcessIdentity, ProcessOutcome, ProcessStarted, Reconciled, SandboxKind, Seq, ToolCall,
    ToolIntent, ToolOutcome, ToolStatus,
};
use ratatui::crossterm::event::KeyModifiers;
use serde_json::json;

fn event(body: RecordBody) -> Event {
    let mut event = record(body);
    event.session = serde_json::from_str("\"019a6d0e-7c00-7000-8000-000000000001\"").unwrap();
    event
}

fn call(op: Op) -> RecordBody {
    RecordBody::ToolCall(ToolCall {
        op,
        call_id: String::new(),
        tool: "shell".into(),
        args_display: "untrusted historical display".into(),
        origin: Origin::User,
    })
}

fn intent(words: serde_json::Value) -> RecordBody {
    let mut args = JsonObject::new();
    args.insert("argv".into(), words);
    RecordBody::ToolIntent(ToolIntent {
        op: OP,
        tool: "shell".into(),
        args: Spill::Inline(args),
        intent_hash: ContentHash::of(b"fixture"),
        cwd: "/work".into(),
        preimage: Some(None),
        observed_absent: Vec::new(),
        sandbox: AppliedSandbox {
            applied: SandboxKind::None,
            network: true,
            signals_scoped: Some(false),
        },
        env_policy: ContentHash::of(b"fixture environment"),
        timeout_ms: 1000,
        policy: Seq(1),
        child: Some(None),
        child_budget_usd: Some(None),
        after: None,
        read_execution: None,
    })
}

fn started(op: Op, pgid: u32) -> RecordBody {
    RecordBody::ProcessStarted(ProcessStarted {
        op,
        supervisor: ProcessIdentity {
            pid: 4,
            start_time: 5,
            boot_id: "fixture".into(),
        },
        pgid,
    })
}

fn outcome(op: Op, ownership: ProcessOwnership, pgid: Option<u32>) -> RecordBody {
    RecordBody::ToolOutcome(ToolOutcome {
        op,
        status: ToolStatus::Error,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(String::new()),
        capture: None,
        touched: None,
        process: Some(ProcessOutcome {
            pgid,
            reaped: ownership == ProcessOwnership::Known,
            ownership,
        }),
        edit: None,
        envelope: None,
    })
}

fn reconciliation(op: Op) -> RecordBody {
    RecordBody::Reconciled(Reconciled {
        op,
        verdict: None,
        note: String::new(),
        ownership: OwnershipSettled::Resolved,
        stop: None,
    })
}

fn prompt() -> App {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    for body in [
        call(OP),
        intent(json!(["echo", "owner"])),
        outcome(OP, ProcessOwnership::Unknown, Some(17)),
    ] {
        app.apply(&event(body));
    }
    app
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shown(app: &App) -> Vec<String> {
    app.view(120).live.iter().map(ToString::to_string).collect()
}

#[test]
fn internal_git_query_ownership_uses_a_fixed_label_without_its_native_arguments() {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    let mut internal = call(OP);
    let RecordBody::ToolCall(call) = &mut internal else {
        unreachable!()
    };
    call.tool = "git".into();
    call.origin = Origin::Engine(EngineOrigin { parent: Seq(3) });
    for body in [
        internal,
        intent(json!(["git", "private-query-argument"])),
        outcome(OP, ProcessOwnership::Unknown, Some(17)),
    ] {
        app.apply(&event(body));
    }
    assert_eq!(shown(&app)[1], "OpenClank internal Git check");
    assert!(!shown(&app).join("\n").contains("private-query-argument"));
    assert_eq!(app.ownership.prompt_op(), Some(OP));
}

#[test]
fn a_completed_internal_check_preserves_the_pending_parent_ownership_evidence() {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    app.apply(&event(call(OP)));
    app.apply(&event(intent(json!(["echo", "parent-command"]))));
    let query = Seq(OP.0 + 1);
    let mut internal = call(query);
    let RecordBody::ToolCall(call) = &mut internal else {
        unreachable!()
    };
    call.tool = "git".into();
    call.origin = Origin::Engine(EngineOrigin { parent: OP });
    app.apply(&event(internal));
    app.apply(&event(outcome(query, ProcessOwnership::Known, None)));
    app.apply(&event(outcome(OP, ProcessOwnership::Unknown, Some(19))));
    assert_eq!(app.ownership.prompt_op(), Some(OP));
    assert_eq!(shown(&app)[1], "shell: \"echo\" \"parent-command\"");
}

#[test]
fn acknowledgement_keys_send_once_and_keep_the_prompt_until_matching_reconciliation() {
    for code in [KeyCode::Char('a'), KeyCode::Enter] {
        let mut app = prompt();
        assert_eq!(
            shown(&app),
            [
                "A process started by this command may still be running.",
                "shell: \"echo\" \"owner\"",
                "Process group 17.",
                "OpenClank cannot check or stop it in this build.",
                "› Acknowledge and continue (a, Enter)",
                "  Quit (q)",
            ]
        );
        assert_eq!(app.ownership.prompt_op(), Some(OP));
        assert_eq!(app.key(key(code)), Some(Command::Acknowledge { op: OP }));
        assert_eq!(app.ownership.prompt_op(), None);
        assert_eq!(app.key(key(code)), None);
        assert_eq!(shown(&app).len(), 6);
        assert_eq!(app.key(key(KeyCode::Char('q'))), Some(Command::Quit));
        app.apply(&event(reconciliation(Seq(8))));
        assert_eq!(shown(&app).len(), 6);
        let mut finished = crate::testing::turn_finished(oclank_core::record::TurnEnd::Error);
        finished.session = event(call(OP)).session;
        app.apply(&finished);
        assert!(app.ownership.active());
        app.apply(&event(reconciliation(OP)));
        assert!(!app.ownership.active());
    }
}

#[test]
fn child_foreign_and_later_stopping_events_cannot_replace_or_close_root_evidence() {
    let mut app = prompt();
    let before = shown(&app);
    for body in [call(OP), intent(json!(["wrong"])), reconciliation(OP)] {
        for child in [true, false] {
            let mut other = event(body.clone());
            if child {
                other.depth = 1;
            } else {
                other.session = SessionId::generate();
            }
            app.apply(&other);
        }
    }
    app.apply(&event(call(Seq(8))));
    app.apply(&event(outcome(Seq(8), ProcessOwnership::Known, None)));
    assert_eq!(shown(&app), before);
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::Acknowledge { op: OP })
    );
}

#[test]
fn process_started_is_group_fallback_and_unavailable_arguments_keep_only_the_tool_name() {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    app.apply(&event(call(OP)));
    let mut unavailable = intent(json!(["not retained"]));
    let RecordBody::ToolIntent(intent) = &mut unavailable else {
        panic!("intent")
    };
    intent.args = Spill::Spilled(PayloadRef {
        payload: PayloadKey::of_field(OP, "args").unwrap(),
        bytes: 1,
        hash: ContentHash::of(b"missing"),
    });
    app.apply(&event(unavailable));
    app.apply(&event(started(OP, 19)));
    app.apply(&event(outcome(OP, ProcessOwnership::Unknown, None)));
    assert_eq!(shown(&app)[1..3], ["shell", "Process group 19."]);
    assert!(
        !shown(&app)
            .join(" ")
            .contains("untrusted historical display")
    );
}

#[test]
fn raw_values_and_assembled_command_are_screened_before_drawing() {
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("known\u{1b}value").unwrap();
    let args = Spill::Inline(
        serde_json::from_value(json!({"argv":["echo","known\u{1b}value","quote\"","\u{1b}"]}))
            .unwrap(),
    );
    let display = command(&args, &redactor).unwrap();
    assert!(!display.contains("known"));
    assert!(!display.contains('\u{1b}'));
    assert!(display.contains("[!]"));
    assert!(display.contains("quote\\\""));
    redactor.add_known_spelling("shell: \"echo\"").unwrap();
    assert_eq!(command(&args, &redactor).unwrap(), "[!]");
    assert_eq!(command(&Spill::Inline(JsonObject::new()), &redactor), None);
    let malformed = Spill::Inline(serde_json::from_value(json!({"argv":[7]})).unwrap());
    assert_eq!(command(&malformed, &redactor), None);
}

#[test]
fn source_consent_keeps_key_priority_and_global_control_keys_keep_their_behavior() {
    let mut app = prompt();
    app.permissions.dispatched();
    assert_eq!(app.key(key(KeyCode::Char('a'))), None);
    let control_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.key(control_c), Some(Command::Cancel));
    let mut handled = event(call(OP));
    handled.kind = EventKind::Permissions(oclank_core::frontend::PermissionEvent::CommandHandled);
    app.apply(&handled);
    app.paste("retained draft");
    assert_eq!(app.key(control_c), None);
    assert_eq!(app.key(control_c), Some(Command::Quit));
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::Acknowledge { op: OP })
    );
}

#[test]
fn known_ownership_drops_evidence_without_opening_an_acknowledgement() {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    app.apply(&event(call(OP)));
    app.apply(&event(intent(json!(["echo", "owner"]))));
    app.apply(&event(outcome(OP, ProcessOwnership::Known, Some(17))));
    assert!(!app.ownership.active());
    assert!(app.ownership.current.is_empty());
    assert_eq!(app.key(key(KeyCode::Enter)), None);
}

#[test]
fn running_command_evidence_requires_both_root_session_and_operation() {
    let mut app = App::new(std::sync::Arc::new(Redactor::new()));
    app.apply(&event(call(OP)));
    app.apply(&event(intent(json!(["echo", "owner"]))));
    app.apply(&event(started(OP, 17)));
    for depth in [0, 1] {
        let mut other = event(intent(json!(["wrong foreign command"])));
        if depth == 0 {
            other.session = SessionId::generate();
        }
        other.depth = depth;
        app.apply(&other);
    }
    let mut wrong = intent(json!(["wrong operation"]));
    let RecordBody::ToolIntent(wrong_intent) = &mut wrong else {
        panic!("intent")
    };
    wrong_intent.op = Seq(8);
    app.apply(&event(wrong));
    app.apply(&event(started(Seq(8), 99)));
    app.apply(&event(outcome(Seq(8), ProcessOwnership::Unknown, Some(99))));
    app.apply(&event(outcome(OP, ProcessOwnership::Unknown, None)));
    assert_eq!(shown(&app)[1], "shell: \"echo\" \"owner\"");
    assert_eq!(shown(&app)[2], "Process group 17.");
}

#[test]
fn escape_cancels_source_loading_without_closing_ownership() {
    let mut app = prompt();
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::Acknowledge { op: OP })
    );
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    let mut loading = event(call(OP));
    loading.kind = EventKind::Permissions(oclank_core::frontend::PermissionEvent::Loading);
    app.apply(&loading);
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    assert!(app.ownership.active());
}
