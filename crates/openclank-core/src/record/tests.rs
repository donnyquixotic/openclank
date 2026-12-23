use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::provider::{ContentBlock, Disposition, MessageRole};
use crate::redact::Redactor;
use crate::scratch::Scratch;

const KEY: &str = "canary-9f8e7d6c5b4a";

fn redactor() -> Arc<Redactor> {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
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
        openclank: "0.0.0".to_owned(),
        forked: None,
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
            sandbox: None,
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
fn text_shaped_like_a_credential_is_kept_as_written() {
    let sessions = Scratch::new();
    let mut writer = Writer::create(&sessions, redactor()).unwrap();
    writer.append(header("/work")).unwrap();
    let pem = concat!("Explain -----BEGIN ", "PRIVATE KEY----- parsing");
    let appended = writer.append(input(pem)).unwrap();
    let RecordBody::UserInput(written) = &appended.record.body else {
        panic!("{appended:?}");
    };
    assert_eq!(written.text, pem);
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
fn a_record_type_this_build_does_not_know_refuses_the_session_as_another_versions() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("kept")]);
    let path = file(&sessions, id);
    let added =
        json!({"seq": 3, "session": id, "at": "2026-11-18T00:00:00.000Z", "type": "added_later"});
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(format!("{added}\n").as_bytes())
        .unwrap();
    for refused in [
        open(&sessions, id, redactor()).err().unwrap(),
        read(&sessions, id).unwrap_err(),
    ] {
        assert!(matches!(refused, OpenError::UnknownRecord { line: 3, .. }));
        assert!(refused.to_string().contains("another version of OpenClank"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 3);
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
    let refused = open(&sessions, id, redactor()).err().unwrap();
    assert!(matches!(refused, OpenError::Schema { schema: 99, .. }));
    assert!(refused.to_string().contains("another version of OpenClank"));
    assert_eq!(list(&sessions).unwrap(), []);
    assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
}

#[test]
fn a_session_open_in_another_writer_cannot_be_opened_and_names_its_process() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    let held = open(&sessions, id, redactor()).unwrap();
    let refused = open(&sessions, id, redactor()).err().unwrap();
    // Windows keeps a held lock from being read.
    let pid = cfg!(unix).then(std::process::id);
    assert!(
        matches!(refused, OpenError::InUse { id: busy, pid: named } if busy == id && named == pid)
    );
    drop(held);
    assert!(open(&sessions, id, redactor()).is_ok());
    let missing = SessionId::generate();
    assert!(matches!(
        open(&sessions, missing, redactor()),
        Err(OpenError::NotFound(_))
    ));
}

#[test]
fn a_claimant_opens_the_session_once_its_holder_lets_go_and_its_claim_goes_with_it() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("fix the parser")]);
    let holder = open(&sessions, id, redactor()).unwrap();
    assert!(held(&sessions, id));
    assert!(!claimed(&sessions, id));
    let claimant = {
        let sessions = sessions.to_path_buf();
        std::thread::spawn(move || {
            take_over(&sessions, id, &redactor(), Duration::from_secs(30))
                .map(|opened| opened.records)
        })
    };
    while !claimed(&sessions, id) {
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(holder);
    let records = claimant.join().unwrap().unwrap();
    assert!(
        records
            .iter()
            .any(|record| record.body == input("fix the parser"))
    );
    assert!(!claimed(&sessions, id), "the claim went with the open");
}

#[test]
fn a_claimant_that_gives_up_withdraws_its_claim() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    let _holder = open(&sessions, id, redactor()).unwrap();
    let started = Instant::now();
    let refused = take_over(&sessions, id, &redactor(), Duration::from_millis(300));
    assert!(matches!(refused, Err(OpenError::InUse { .. })));
    assert!(started.elapsed() >= Duration::from_millis(300), "it waited");
    assert!(!claimed(&sessions, id));
}

#[test]
fn opening_a_session_removes_a_claim_left_from_before() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    fs::write(sessions.join(id.to_string()).join("claim"), "").unwrap();
    assert!(!held(&sessions, id));
    let _opened = open(&sessions, id, redactor()).unwrap();
    assert!(
        !claimed(&sessions, id),
        "a later holder doesn't let go for it"
    );
}

#[test]
fn only_a_file_is_a_claim_and_nothing_else_at_its_name_keeps_a_session_shut() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    fs::create_dir(sessions.join(id.to_string()).join("claim")).unwrap();
    assert!(!claimed(&sessions, id));
    drop(open(&sessions, id, redactor()).unwrap());
    assert!(take_over(&sessions, id, &redactor(), Duration::ZERO).is_ok());
}

#[test]
fn asking_whether_a_session_is_held_leaves_its_lock_as_it_was() {
    let sessions = Scratch::new();
    let id = session(&sessions, Vec::new());
    let lock = sessions.join(id.to_string()).join("lock");
    fs::write(&lock, "4242").unwrap();
    assert!(!held(&sessions, id));
    assert_eq!(fs::read_to_string(&lock).unwrap(), "4242");
}

#[test]
fn taking_over_a_missing_session_says_it_is_missing() {
    let sessions = Scratch::new();
    let missing = SessionId::generate();
    assert!(matches!(
        take_over(&sessions, missing, &redactor(), Duration::ZERO),
        Err(OpenError::NotFound(id)) if id == missing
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
fn the_last_input_wanted_is_found_behind_megabytes_and_a_torn_final_line() {
    let sessions = Scratch::new();
    let goal = RecordBody::UserInput(UserInput {
        text: "x".repeat(3 << 20),
        source: InputSource::Goal,
        state: InputState::Immediate,
    });
    let id = session(
        &sessions,
        vec![input("fix the parser"), input("now its tests"), goal],
    );
    OpenOptions::new()
        .append(true)
        .open(file(&sessions, id))
        .unwrap()
        .write_all(br#"{"seq":5,"session":"x","at":"y","type":"user_input","text":"torn"#)
        .unwrap();
    let typed = |input: &UserInput| input.source == InputSource::Tui;
    assert_eq!(
        last_input(&sessions, id, typed).as_deref(),
        Some("now its tests")
    );
    assert_eq!(
        last_input(&sessions, id, |input| input.text.starts_with("fix")).as_deref(),
        Some("fix the parser")
    );
    assert_eq!(last_input(&sessions, id, |_| false), None);
    assert_eq!(last_input(&sessions, SessionId::generate(), typed), None);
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
                sandbox: None,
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
fn the_context_is_the_last_completed_request_and_its_output() {
    let outcome = |op, status, input| {
        RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(op),
            attempt: 1,
            status,
            error: None,
            usage: Usage {
                input,
                output: 10,
                cache_read: 1_000,
                cache_write: 100,
            },
            cost_usd: None,
            stop_reason: None,
        })
    };
    let records = [
        record(1, outcome(1, RequestStatus::Completed, 5)),
        record(2, outcome(2, RequestStatus::Error, 900)),
    ];
    assert_eq!(Conversation::of(&records).unwrap().context, 1_115);
    assert_eq!(Conversation::of(&[]).unwrap().context, 0);
}

#[test]
fn the_fold_adds_every_outcomes_cost_and_notes_a_price_unknown() {
    let outcome = |op, cost_usd| {
        RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(op),
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage::default(),
            cost_usd,
            stop_reason: Some(StopReason::End),
        })
    };
    let started = RecordBody::RequestStarted(RequestStarted {
        op: Seq(5),
        attempt: 1,
        endpoint: "local".to_owned(),
        model: "qwen".to_owned(),
    });
    let records = [
        record(1, outcome(1, Some("0.01".parse().unwrap()))),
        record(2, outcome(2, Some("0.02".parse().unwrap()))),
        record(3, outcome(3, None)),
        record(5, started),
    ];
    assert_eq!(
        Conversation::of(&records).unwrap().spent,
        Spending {
            usd: "0.03".parse().unwrap(),
            unpriced: true,
        }
    );
}

/// A session as 1.0.0 writes it, one line of each record type, taken from
/// sessions its own tests wrote. Every later version reads it as it is: a
/// change that breaks it needs another schema.
const WRITTEN_BY_1_0_0: &str = include_str!("fixtures/1.0.0.jsonl");

#[test]
fn every_record_type_as_1_0_0_wrote_it_still_reads() {
    let scratch = Scratch::new();
    let id: SessionId = "019a6d0e-7c00-7000-8000-0000000000a1".parse().unwrap();
    let path = file(&scratch, id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, WRITTEN_BY_1_0_0).unwrap();
    let records = read(&scratch, id).unwrap();
    assert_eq!(records.len(), WRITTEN_BY_1_0_0.lines().count());
    let types: std::collections::BTreeSet<String> = records
        .iter()
        .map(|record| serde_json::to_value(record).unwrap()["type"].to_string())
        .collect();
    assert_eq!(types.len(), 36, "one of each type 1.0.0 writes");
    // Everything written reads back as it was, nothing dropped or renamed;
    // a field a later version adds may be there too.
    for (record, line) in records.iter().zip(WRITTEN_BY_1_0_0.lines()) {
        let written: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(
            holds(&serde_json::to_value(record).unwrap(), &written),
            "{line}"
        );
    }
}

#[test]
fn a_background_commands_end_says_how_long_it_ran_when_that_is_known() {
    let with = json!({
        "type": "background_command_ended",
        "op": 8,
        "ending": "exited",
        "exit": { "code": 0 },
        "duration_ms": 1004,
        "text": "It ended.",
    });
    let mut without = with.clone();
    without.as_object_mut().unwrap().remove("duration_ms");
    for (written, duration_ms) in [(with, Some(1004)), (without, None)] {
        let body: RecordBody = serde_json::from_value(written.clone()).unwrap();
        assert_eq!(
            body,
            RecordBody::BackgroundCommandEnded(BackgroundCommandEnded {
                op: Seq(8),
                ending: CommandEnding::Exited,
                exit: Some(Exit::Code(0)),
                duration_ms,
                text: "It ended.".to_owned(),
            })
        );
        assert_eq!(serde_json::to_value(body).unwrap(), written);
    }
}

/// Whether `read` holds everything `written` does, with the same values.
fn holds(read: &serde_json::Value, written: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (read, written) {
        (Value::Object(read), Value::Object(written)) => written
            .iter()
            .all(|(key, value)| read.get(key).is_some_and(|read| holds(read, value))),
        (Value::Array(read), Value::Array(written)) => {
            read.len() == written.len()
                && read
                    .iter()
                    .zip(written)
                    .all(|(read, written)| holds(read, written))
        }
        _ => read == written,
    }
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

#[test]
fn a_skill_is_replayed_from_its_record_and_one_given_back_is_never_sent() {
    let loaded = |seq: u64, input: u64, text: &str| {
        record(
            seq,
            RecordBody::SkillLoaded(SkillLoaded {
                input: Seq(input),
                name: "deploy".to_owned(),
                path: Some("/skills/deploy/SKILL.md".to_owned()),
                text: text.to_owned(),
            }),
        )
    };
    let records = [
        record(1, header("/work")),
        record(2, input("/deploy staging")),
        loaded(3, 2, "Ship staging, as the skill said then."),
        record(
            4,
            RecordBody::TurnStarted(TurnStarted {
                turn: 1,
                inputs: vec![Seq(2)],
                mode: PermissionMode::Ask,
                model: model(),
            }),
        ),
        record(5, input("/deploy prod")),
        loaded(6, 5, "Ship prod."),
        record(
            7,
            RecordBody::InputReturned(InputReturned {
                inputs: vec![Seq(5)],
                text: "/deploy prod".to_owned(),
            }),
        ),
    ];
    let conversation = Conversation::of(&records).unwrap();
    assert_eq!(conversation.queued, Vec::<Seq>::new());
    assert_eq!(conversation.messages.len(), 1);
    assert_eq!(
        conversation.messages[0].content,
        [
            ContentBlock::Text {
                text: "/deploy staging".to_owned()
            },
            ContentBlock::Text {
                text: "Ship staging, as the skill said then.".to_owned()
            },
        ]
    );
}

#[test]
fn an_attached_file_is_replayed_from_its_record() {
    let records = [
        record(1, header("/work")),
        record(2, input("see @notes.md")),
        record(
            3,
            RecordBody::TurnStarted(TurnStarted {
                turn: 1,
                inputs: vec![Seq(2)],
                mode: PermissionMode::Ask,
                model: model(),
            }),
        ),
        record(
            4,
            RecordBody::FileAttached(FileAttached {
                input: Seq(2),
                path: "notes.md".to_owned(),
                text: "The user attached notes.md:\nas it was then".to_owned(),
            }),
        ),
    ];
    let conversation = Conversation::of(&records).unwrap();
    assert_eq!(
        conversation.messages[0].content,
        [
            ContentBlock::Text {
                text: "see @notes.md".to_owned()
            },
            ContentBlock::Text {
                text: "The user attached notes.md:\nas it was then".to_owned()
            },
        ]
    );
}

#[test]
fn a_command_intent_says_where_it_runs_and_an_older_one_reads_as_outside() {
    let intent = ToolIntent {
        op: Seq(2),
        tool: "shell".to_owned(),
        args: JsonObject::new(),
        sandbox: Some(Sandbox::Sandboxed),
    };
    let line = serde_json::to_string(&intent).unwrap();
    assert!(line.ends_with(r#","sandbox":"sandboxed"}"#), "{line}");
    let older: ToolIntent = serde_json::from_str(r#"{"op":2,"tool":"shell","args":{}}"#).unwrap();
    assert_eq!(older.sandbox, None);
    let outside = ToolIntent {
        sandbox: Some(Sandbox::Outside),
        ..intent
    };
    assert!(
        serde_json::to_string(&outside)
            .unwrap()
            .contains(r#""sandbox":"outside""#)
    );
    let networked = ToolIntent {
        sandbox: Some(Sandbox::SandboxedWithNetwork),
        ..outside
    };
    assert!(
        serde_json::to_string(&networked)
            .unwrap()
            .contains(r#""sandbox":"sandboxed_with_network""#)
    );
}

#[test]
fn only_a_shell_call_with_background_starts_a_background_command() {
    let started = |tool: &str, background: bool| {
        let args = json!({ "command": "npm run dev", "background": background });
        let intent: ToolIntent =
            serde_json::from_value(json!({ "op": 1, "tool": tool, "args": args })).unwrap();
        intent.background_command().map(str::to_owned)
    };
    assert_eq!(started("shell", true).as_deref(), Some("npm run dev"));
    assert_eq!(started("shell", false), None);
    assert_eq!(started("mcp__jobs__run", true), None);
}

#[test]
fn money_shows_whole_or_to_two_to_four_decimal_places_and_records_keep_every_digit() {
    let money = |text: &str| text.parse::<Money>().unwrap();

    assert_eq!(money("0.0009239").shown(), "$0.0009");
    assert_eq!(money("0.000548525").shown(), "$0.0005");
    assert_eq!(money("0.004022300").shown(), "$0.004");
    assert_eq!(money("1.23456").shown(), "$1.2346");
    assert_eq!(money("12").shown(), "$12");
    assert_eq!(money("0.3").shown(), "$0.30");
    assert_eq!(money("1.49998").shown(), "$1.50");
    assert_eq!(money("0.12").shown(), "$0.12");
    assert_eq!(money("0.0412").shown(), "$0.0412");
    assert_eq!(money("0.0000038").shown(), "<$0.0001");
    assert_eq!(Money::ZERO.shown(), "$0");
    assert_eq!(money("0.0009239").to_string(), "0.0009239");
}

#[test]
fn a_fork_lists_only_once_sent_to_and_by_its_first_input_since_the_fork() {
    let sessions = Scratch::new();
    let id = session(&sessions, vec![input("fix the parser")]);
    let records = read(&sessions, id).unwrap();
    let fork = fork(&sessions, &records).unwrap();
    let listed = |id| {
        list(&sessions)
            .unwrap()
            .into_iter()
            .find(|session| session.id == id)
            .unwrap()
    };
    let copy = listed(fork);
    assert!(copy.forked);
    assert_eq!(copy.first_input, None, "nothing sent since the fork");
    let mut opened = open(&sessions, fork, redactor()).unwrap();
    opened.writer.append(input("now the tests")).unwrap();
    assert_eq!(listed(fork).first_input.as_deref(), Some("now the tests"));
    assert!(!listed(id).forked);
}

#[test]
fn a_refused_payment_recorded_as_final_still_reads() {
    let older: ErrorInfo =
        serde_json::from_str(r#"{"class":"final","message":"the endpoint answered 402"}"#).unwrap();
    assert_eq!(older.class, ErrorClass::Final);
    let limited = ErrorInfo {
        class: ErrorClass::Limited,
        message: "the endpoint answered 429".to_owned(),
    };
    assert!(
        serde_json::to_string(&limited)
            .unwrap()
            .starts_with(r#"{"class":"limited","#)
    );
}

#[test]
fn an_engine_errors_class_is_written_by_name() {
    let names = [
        (Refusal::Model, "model"),
        (Refusal::Answer, "answer"),
        (Refusal::Mode, "mode"),
        (Refusal::Rules, "rules"),
        (Refusal::Skill, "skill"),
        (Refusal::Attachment, "attachment"),
        (Refusal::Compact, "compact"),
        (Refusal::Undo, "undo"),
        (Refusal::Plan, "plan"),
        (Refusal::Delegate, "delegate"),
        (Refusal::Goal, "goal"),
        (Refusal::Hook, "hook"),
        (Refusal::Reply, "reply"),
        (Refusal::Budget, "budget"),
        (Refusal::Fork, "fork"),
        (Refusal::Fallback, "fallback"),
    ];
    for (refusal, name) in names {
        assert_eq!(refusal.as_str(), name);
    }
    let unknown = r#"{"class":"weather","message":"it rains"}"#;
    let error: EngineError = serde_json::from_str(unknown).unwrap();
    assert!(names.iter().all(|&(refusal, _)| !error.is(refusal)));
    assert_eq!(serde_json::to_string(&error).unwrap(), unknown);
}
