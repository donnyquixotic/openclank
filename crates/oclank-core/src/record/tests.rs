use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::provider::{ContentBlock, Disposition, MessageRole};
use crate::redact::Redactor;
use crate::scratch::Scratch;

const KEY: &str = "canary-9f8e7d6c5b4a";

fn redactor() -> Arc<Redactor> {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    Arc::new(redactor)
}

fn model() -> Binding {
    Binding {
        endpoint: "local".to_owned(),
        model: "qwen".to_owned(),
        effort: None,
    }
}

fn header(workspace: &str) -> RecordBody {
    RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: workspace.to_owned(),
        model: model(),
        oclank: "0.0.0".to_owned(),
    })
}

fn input(text: &str) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    })
}

/// A session under `sessions` holding a header and `bodies`, closed again.
fn session(sessions: &Path, bodies: Vec<RecordBody>) -> SessionId {
    let mut writer = Writer::create(sessions, redactor()).unwrap();
    writer.append(header("/work")).unwrap();
    for body in bodies {
        writer.append(body).unwrap();
    }
    writer.session()
}

fn file(sessions: &Path, id: SessionId) -> PathBuf {
    sessions.join(id.to_string()).join("session.jsonl")
}

#[test]
fn every_line_is_one_record_of_its_session_numbered_from_one() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("hello")]);
    let text = fs::read_to_string(file(&sessions, id)).unwrap();
    let records: Vec<Record> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|record| record.session == id));
    assert_eq!([records[0].seq, records[1].seq], [Seq(1), Seq(2)]);
    assert!(text.ends_with('\n'));
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["type"], "header");
    assert_eq!(line["schema"], SCHEMA);
    assert_eq!(line["session"], id.to_string());
}

#[test]
fn a_configured_key_never_reaches_the_file_in_any_field() {
    let sessions = Scratch::new();
    let mut writer = Writer::create(&sessions, redactor()).unwrap();
    writer.append(header("/work")).unwrap();
    let mut args = JsonObject::new();
    args.insert("command".to_owned(), json!(format!("curl -H 'x: {KEY}'")));
    let appended = writer
        .append_synced(RecordBody::ToolIntent(ToolIntent {
            op: Seq(2),
            tool: "shell".to_owned(),
            args,
        }))
        .unwrap();
    assert!(!appended.line.contains(KEY));
    let RecordBody::ToolIntent(intent) = &appended.record.body else {
        panic!("{appended:?}");
    };
    assert!(!intent.args["command"].as_str().unwrap().contains(KEY));
    let written = fs::read_to_string(file(&sessions, writer.session())).unwrap();
    assert!(!written.contains(KEY));
    assert_eq!(written.lines().nth(1), Some(appended.line.as_str()));
}

#[test]
fn text_shaped_like_a_credential_is_redacted_within_its_field() {
    let sessions = Scratch::new();
    let mut writer = Writer::create(&sessions, redactor()).unwrap();
    writer.append(header("/work")).unwrap();
    let pem = concat!("Explain -----BEGIN ", "PRIVATE KEY----- parsing");
    let appended = writer.append(input(pem)).unwrap();
    let RecordBody::UserInput(written) = &appended.record.body else {
        panic!("{appended:?}");
    };
    assert!(written.text.starts_with("Explain "), "{}", written.text);
    assert!(!written.text.contains(concat!("BEGIN ", "PRIVATE")));
    // The session goes on, and reads back whole.
    writer.append(input("next")).unwrap();
    let id = writer.session();
    drop(writer);
    let opened = open(&sessions, id, redactor()).unwrap();
    assert_eq!(opened.records.len(), 3);
    assert_eq!(opened.records[1], appended.record);
}

#[test]
fn a_reopened_session_continues_its_numbering() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("one")]);
    let mut opened = open(&sessions, id, redactor()).unwrap();
    assert_eq!(opened.records.len(), 2);
    let appended = opened.writer.append(input("two")).unwrap();
    assert_eq!(appended.record.seq, Seq(3));
    assert_eq!(appended.record.session, id);
}

#[test]
fn a_torn_final_line_is_cut_off_and_the_repair_recorded() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("kept")]);
    let path = file(&sessions, id);
    let whole = fs::read(&path).unwrap();
    let torn = br#"{"seq":3,"session":"#;
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(torn)
        .unwrap();
    let opened = open(&sessions, id, redactor()).unwrap();
    let repair = opened.records.last().unwrap();
    assert_eq!(repair.seq, Seq(3));
    assert_eq!(
        repair.body,
        RecordBody::Repair(Repair {
            dropped_bytes: torn.len() as u64
        })
    );
    let text = fs::read(&path).unwrap();
    assert!(text.starts_with(&whole));
    assert!(
        String::from_utf8(text[whole.len()..].to_vec())
            .unwrap()
            .contains(r#""type":"repair""#)
    );
}

#[test]
fn a_damaged_complete_line_refuses_the_session() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("kept")]);
    OpenOptions::new()
        .append(true)
        .open(file(&sessions, id))
        .unwrap()
        .write_all(b"not a record\n")
        .unwrap();
    assert!(matches!(
        open(&sessions, id, redactor()),
        Err(OpenError::Corrupt { line: 3, .. })
    ));
}

#[test]
fn a_session_in_another_schema_is_refused_and_left_out_of_the_list() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("old")]);
    let path = file(&sessions, id);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replacen(&format!(r#""schema":{SCHEMA}"#), r#""schema":99"#, 1),
    )
    .unwrap();
    assert!(matches!(
        open(&sessions, id, redactor()),
        Err(OpenError::Schema { schema: 99, .. })
    ));
    assert_eq!(list(&sessions).unwrap(), []);
    assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
}

#[test]
fn a_session_open_in_another_writer_cannot_be_opened() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    let held = open(&sessions, id, redactor()).unwrap();
    assert!(matches!(
        open(&sessions, id, redactor()),
        Err(OpenError::InUse(busy)) if busy == id
    ));
    drop(held);
    assert!(open(&sessions, id, redactor()).is_ok());
    let missing = SessionId::generate();
    assert!(matches!(
        open(&sessions, missing, redactor()),
        Err(OpenError::NotFound(_))
    ));
}

#[test]
fn the_list_names_each_sessions_workspace_and_first_input() {
    let sessions = Scratch::new();
    let first = session(
        &sessions,
        vec![input("fix the parser"), input("and its tests")],
    );
    let second = session(&sessions, Vec::new());
    let listed = list(&sessions).unwrap();
    assert_eq!(
        listed.iter().map(|session| session.id).collect::<Vec<_>>(),
        [first, second]
    );
    assert_eq!(listed[0].workspace, "/work");
    assert_eq!(listed[0].first_input.as_deref(), Some("fix the parser"));
    assert_eq!(listed[1].first_input, None);
    assert_eq!(list(&sessions.join("missing")).unwrap(), []);
}

#[test]
fn a_session_can_be_read_while_another_writer_holds_it() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("one")]);
    let held = open(&sessions, id, redactor()).unwrap();
    OpenOptions::new()
        .append(true)
        .open(file(&sessions, id))
        .unwrap()
        .write_all(b"{\"torn")
        .unwrap();
    let records = read(&sessions, id).unwrap();
    assert_eq!(records, held.records);
    assert!(matches!(
        read(&sessions, SessionId::generate()),
        Err(OpenError::NotFound(_))
    ));
}

#[test]
fn outputs_and_undo_copies_are_kept_beside_the_records() {
    let sessions = Scratch::new();
    let writer = Writer::create(&sessions, redactor()).unwrap();
    writer.save_output(Seq(7), "all of it").unwrap();
    writer.save_preimage(Seq(9), b"before").unwrap();
    let dir = sessions.join(writer.session().to_string());
    assert_eq!(
        fs::read_to_string(dir.join("output/7.txt")).unwrap(),
        "all of it"
    );
    assert_eq!(fs::read(dir.join("undo/9")).unwrap(), b"before");
}

fn record(seq: u64, body: RecordBody) -> Record {
    Record {
        seq: Seq(seq),
        session: SessionId::generate(),
        at: String::new(),
        body,
    }
}

fn tool_use(id: &str) -> ContentBlock {
    ContentBlock::ToolUse {
        id: id.to_owned(),
        name: "shell".to_owned(),
        disposition: Disposition::Executable,
        args: JsonObject::new(),
        display: None,
    }
}

#[test]
fn the_fold_delivers_inputs_at_their_turn_and_answers_calls_in_order() {
    let records = [
        record(1, header("/work")),
        record(2, input("first")),
        record(3, input("waiting")),
        record(
            4,
            RecordBody::TurnStarted(TurnStarted {
                turn: 1,
                inputs: vec![Seq(2)],
                mode: PermissionMode::Ask,
                model: model(),
            }),
        ),
        record(
            5,
            RecordBody::ModelOutput(ModelOutput {
                op: Seq(5),
                attempt: 1,
                content: vec![tool_use("a"), tool_use("b")],
                partial: false,
                truncated_output: false,
            }),
        ),
        record(
            6,
            RecordBody::ToolCall(ToolCall {
                op: Seq(6),
                call_id: "a".to_owned(),
                tool: "shell".to_owned(),
                args_display: String::new(),
            }),
        ),
        record(
            7,
            RecordBody::ToolIntent(ToolIntent {
                op: Seq(6),
                tool: "shell".to_owned(),
                args: JsonObject::new(),
            }),
        ),
    ];
    let conversation = Conversation::of(&records).unwrap();
    assert_eq!(conversation.queued, [Seq(3)]);
    assert_eq!(conversation.open_turn, Some(1));
    assert_eq!(
        conversation
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        [MessageRole::User, MessageRole::Assistant]
    );
    assert_eq!(
        conversation.open_calls,
        [
            OpenCall {
                call_id: "a".to_owned(),
                tool: "shell".to_owned(),
                op: Some(Seq(6)),
                started: true,
            },
            OpenCall {
                call_id: "b".to_owned(),
                tool: "shell".to_owned(),
                op: None,
                started: false,
            },
        ]
    );
    let mut answered = records.to_vec();
    answered.push(record(
        8,
        RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(6),
            status: ToolStatus::Error,
            reason: None,
            error: None,
            exit: Some(Exit::Code(1)),
            duration_ms: 3,
            result: "Exit code 1.".to_owned(),
            edit: None,
        }),
    ));
    let conversation = Conversation::of(&answered).unwrap();
    assert_eq!(conversation.open_calls.len(), 1);
    assert_eq!(
        conversation.messages.last().unwrap().content,
        [ContentBlock::ToolResult {
            tool_use_id: "a".to_owned(),
            text: "Exit code 1.".to_owned(),
            is_error: true,
        }]
    );
}

#[test]
fn the_fold_counts_costs_and_keeps_an_open_reservation_uncertain() {
    let money = |text: &str| -> Money { text.parse().unwrap() };
    let reserved = |op, attempt| {
        RecordBody::RequestReserved(RequestReserved {
            op: Seq(op),
            attempt,
            endpoint: "local".to_owned(),
            model: "qwen".to_owned(),
            reservation_usd: money("0.5"),
            budget_remaining_usd: None,
            output_limit: 100,
        })
    };
    let records = [
        record(1, reserved(1, 1)),
        record(
            2,
            RecordBody::RequestOutcome(RequestOutcome {
                op: Seq(1),
                attempt: 1,
                status: RequestStatus::Completed,
                error: None,
                usage: Usage::default(),
                accounting: Accounting::Settled,
                cost_usd: Cost {
                    charged: money("0.01"),
                    uncertain: Money::ZERO,
                },
                stop_reason: Some(StopReason::End),
            }),
        ),
        record(3, reserved(3, 1)),
    ];
    let spent = Conversation::of(&records).unwrap().spent;
    assert_eq!(spent.charged, money("0.01"));
    assert_eq!(spent.uncertain, money("0.5"));
}

#[test]
fn a_session_id_is_a_canonical_version_seven_uuid() {
    let id = SessionId::generate();
    assert_eq!(id.to_string().parse::<SessionId>(), Ok(id));
    for text in [
        "not-an-id",
        "019A6D0E-7C00-7000-8000-000000000001",
        "019a6d0e7c0070008000000000000001",
        "019a6d0e-7c00-4000-8000-000000000001",
    ] {
        assert_eq!(text.parse::<SessionId>(), Err(InvalidSessionId), "{text}");
    }
}
