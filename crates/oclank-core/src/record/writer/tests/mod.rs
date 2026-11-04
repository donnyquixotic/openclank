use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::provider::{Disposition, Protocol};
use crate::record::sim::{Fault, SimFs};
use crate::record::*;

mod content;

const KNOWN: &str = "canary-9f8e7d6c5b4a";

fn layout() -> Layout {
    Layout::new(PathBuf::from("/data/sessions/s"))
}

fn new_session() -> NewSession {
    NewSession {
        id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
        repository: "/work/proj".to_owned(),
        worktree: "/work/proj".to_owned(),
        branch: None,
        parent: None,
    }
}

/// A file system where only the sessions directory already exists, so that
/// everything the writer creates has to be made durable by the writer.
fn new_fs() -> SimFs {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    fs
}

fn try_create(fs: &SimFs) -> Result<Writer, WriteError> {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KNOWN).unwrap();
    Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        layout(),
        new_session(),
    )
}

fn create(fs: &SimFs) -> Writer {
    try_create(fs).unwrap()
}

#[test]
fn capture_context_does_not_block_queued_input_records() {
    let mut writer = create(&new_fs());
    let context = writer.capture_context();
    let mut collector = context.collector().unwrap();
    collector.push(KNOWN.as_bytes()).unwrap();
    let RecordBody::UserInput(mut queued) = input("arriving input") else {
        panic!("input fixture");
    };
    queued.state = InputState::Queued;
    let appended = writer.append(RecordBody::UserInput(queued)).unwrap();
    assert!(matches!(
        appended.record.body,
        RecordBody::UserInput(UserInput {
            state: InputState::Queued,
            ..
        })
    ));
    let prepared = collector.finish().unwrap();
    assert!(prepared.matches_context(&writer.capture_context()));
    assert!(!prepared.info().retained.text.contains(KNOWN));
}

fn title(text: &str) -> RecordBody {
    RecordBody::Title(Title {
        text: text.to_owned(),
    })
}

fn input(text: &str) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    })
}

fn model_output(content: Vec<StoredBlock>) -> RecordBody {
    RecordBody::ModelOutput(ModelOutput {
        op: Seq(2),
        attempt: 1,
        content,
        partial: false,
        truncated_output: false,
    })
}

fn text_block(len: usize) -> StoredBlock {
    StoredBlock::Text {
        text: Spill::Inline("x".repeat(len)),
    }
}

fn call(args: Value) -> StoredBlock {
    let Value::Object(args) = args else {
        panic!("arguments are an object");
    };
    StoredBlock::ToolUse {
        id: "call_1".to_owned(),
        name: "shell".to_owned(),
        disposition: Disposition::Executable,
        args: Spill::Inline(args),
        display: None,
    }
}

fn intent(args: Value, cwd: &str) -> RecordBody {
    let Value::Object(args) = args else {
        panic!("arguments are an object");
    };
    let hash = ContentHash::of(b"intent");
    RecordBody::ToolIntent(ToolIntent {
        op: Seq(2),
        tool: "shell".to_owned(),
        args: Spill::Inline(args),
        intent_hash: hash.clone(),
        cwd: cwd.to_owned(),
        preimage: None,
        observed_absent: Vec::new(),
        sandbox: AppliedSandbox {
            applied: SandboxKind::None,
            network: false,
            signals_scoped: false,
        },
        env_policy: hash,
        timeout_ms: 1000,
        policy: Seq(1),
        child: None,
        child_budget_usd: None,
    })
}

fn file(fs: &SimFs, segment: u32) -> Vec<u8> {
    fs.snapshot()[&layout().segment(segment)].clone()
}

fn durable_records(fs: &SimFs, segment: u32) -> Vec<Record> {
    let crashed = fs.crash(0);
    let Some(bytes) = crashed.snapshot().remove(&layout().segment(segment)) else {
        return Vec::new();
    };
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn last_record(fs: &SimFs, segment: u32) -> Record {
    let bytes = file(fs, segment);
    let text = String::from_utf8(bytes).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

fn only_output(record: Record) -> ModelOutput {
    let RecordBody::ModelOutput(output) = record.body else {
        panic!("not a model output");
    };
    output
}

/// Stops the process at each effect of `step` in turn and hands every crash
/// to `check`.
fn at_every_stop(step: impl Fn(&SimFs), check: impl Fn(&SimFs)) {
    for at in 0.. {
        let fs = new_fs();
        fs.plan(at, Fault::Stop);
        step(&fs);
        check(&fs.crash(0));
        if !fs.is_stopped() {
            assert!(at > 0, "the step ran no effects");
            return;
        }
    }
}

#[test]
fn a_new_session_starts_with_a_durable_header() {
    let fs = new_fs();
    let writer = create(&fs);
    assert_eq!(writer.next_seq(), Seq(2));
    let records = durable_records(&fs, 1);
    let [header] = records.as_slice() else {
        panic!("one record");
    };
    assert_eq!(header.seq, Seq(1));
    let RecordBody::Header(header) = &header.body else {
        panic!("not a header");
    };
    assert_eq!(header.schema, SCHEMA);
    assert_eq!(header.first_seq, Seq(1));
    assert_eq!(header.oclank, crate::VERSION);
}

#[test]
fn a_crash_during_creation_leaves_no_segment_or_a_whole_one() {
    at_every_stop(
        |fs| drop(try_create(fs)),
        |crashed| {
            if let Some(bytes) = crashed.snapshot().get(&layout().segment(1)) {
                let line = std::str::from_utf8(bytes).unwrap();
                assert!(line.ends_with('\n'));
                serde_json::from_str::<Record>(line).unwrap();
            }
        },
    );
}

#[test]
fn a_second_writer_is_refused_while_the_first_lives() {
    let fs = new_fs();
    let _writer = create(&fs);
    let refused = try_create(&fs).err().unwrap();
    assert!(matches!(&refused, WriteError::InUse { owner } if owner.contains("pid")));
}

#[test]
fn creating_over_an_existing_session_is_refused_and_keeps_its_records() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(input("kept")).unwrap();
    drop(writer);
    let before = file(&fs, 1);
    assert!(matches!(try_create(&fs), Err(WriteError::Exists)));
    assert_eq!(file(&fs, 1), before);
}

#[test]
fn creation_may_retry_over_a_first_segment_that_never_appeared() {
    let fs = new_fs();
    fs.put(&layout().segment_tmp(1), b"{\"seq\":1");
    assert!(try_create(&fs).is_ok());
}

#[test]
fn a_session_under_new_parents_survives_a_crash() {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data"));
    let mut writer = create(&fs);
    writer.append(input("hello")).unwrap();
    assert_eq!(durable_records(&fs, 1).len(), 2);
}

#[test]
fn a_retry_after_any_failed_step_of_creation_leaves_records_durable() {
    for parents in ["/data", "/data/sessions"] {
        for at in 0.. {
            let fs = SimFs::new();
            fs.put_dir(Path::new(parents));
            fs.plan(at, Fault::Fail);
            let first = try_create(&fs);
            if fs.steps() <= at {
                break;
            }
            let writer = first.or_else(|_| try_create(&fs));
            // A failure after the header took its name leaves a session,
            // which creation must not touch and an opener can continue.
            if let Ok(mut writer) = writer {
                writer.append(input("hello")).unwrap();
                let survived = durable_records(&fs, 1).len();
                assert_eq!(survived, 2, "under {parents}, step {at} failed");
            }
        }
    }
}

#[test]
fn an_existing_parent_we_may_not_read_does_not_stop_creation() {
    for parent in ["/", "/data"] {
        let fs = new_fs();
        fs.fail_syncs_of(Path::new(parent), ErrorKind::PermissionDenied);
        assert!(try_create(&fs).is_ok(), "{parent}");
    }
}

#[test]
fn any_other_sync_failure_of_an_existing_parent_stops_creation() {
    for parent in ["/", "/data"] {
        let fs = new_fs();
        fs.fail_syncs_of(Path::new(parent), ErrorKind::Other);
        assert!(
            matches!(try_create(&fs), Err(WriteError::Create(_))),
            "{parent}"
        );
    }
}

#[test]
fn a_retry_is_refused_while_a_new_ancestor_cannot_be_made_durable() {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data"));
    fs.fail_syncs_of(Path::new("/data"), ErrorKind::Other);
    assert!(matches!(try_create(&fs), Err(WriteError::Create(_))));
    assert!(
        matches!(try_create(&fs), Err(WriteError::Create(_))),
        "the name exists, which says nothing about whether it is durable"
    );
}

#[test]
fn a_new_name_must_be_synced_even_when_permission_is_denied() {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data"));
    fs.fail_syncs_of(Path::new("/data"), ErrorKind::PermissionDenied);
    assert!(matches!(try_create(&fs), Err(WriteError::Create(_))));
}

#[test]
fn a_session_directory_that_cannot_be_made_durable_is_never_accepted() {
    for kind in [ErrorKind::Other, ErrorKind::PermissionDenied] {
        let fs = new_fs();
        fs.fail_syncs_of(Path::new("/data/sessions"), kind);
        assert!(matches!(try_create(&fs), Err(WriteError::Create(_))));
        assert!(
            matches!(try_create(&fs), Err(WriteError::Create(_))),
            "a retry finds the directory, and must still not claim it is durable"
        );
    }
}

#[test]
fn a_header_too_large_to_rotate_is_refused_before_it_is_published() {
    let session = |repository: String| {
        let mut session = new_session();
        session.repository = repository;
        session
    };
    let attempt = |fs: &SimFs, repository: String| {
        Writer::create(
            Arc::new(fs.clone()),
            Arc::new(Redactor::new()),
            layout(),
            session(repository),
        )
    };

    let fs = new_fs();
    let refused = attempt(&fs, "x".repeat(MAX_LINE_BYTES));
    assert!(matches!(refused, Err(WriteError::Create(_))));
    assert!(!fs.snapshot().contains_key(&layout().segment(1)));

    let fs = new_fs();
    let mut writer = attempt(&fs, "x".repeat(MAX_LINE_BYTES / 2 - 1024)).unwrap();
    writer.rotate().unwrap();
}

#[test]
fn a_relative_session_directory_is_created_and_survives_a_crash() {
    let relative = Layout::new(PathBuf::from("data/sessions/s"));
    let fs = SimFs::new();
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(Redactor::new()),
        relative.clone(),
        new_session(),
    )
    .unwrap();
    writer.append(input("hello")).unwrap();
    assert!(fs.crash(0).snapshot().contains_key(&relative.segment(1)));
}

#[test]
fn creation_refuses_a_header_that_came_up_short() {
    let fs = new_fs();
    fs.shorten_next_write(3);
    assert!(matches!(try_create(&fs), Err(WriteError::Create(_))));
    assert!(!fs.snapshot().contains_key(&layout().segment(1)));
}

#[test]
fn rotation_refuses_a_header_that_came_up_short() {
    let fs = new_fs();
    let mut writer = create(&fs);
    fs.shorten_write_after(1);
    assert!(matches!(writer.rotate(), Err(WriteError::Damaged(_))));
    assert!(!fs.snapshot().contains_key(&layout().segment(2)));
}

#[test]
fn a_synced_record_is_durable_when_append_returns() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(input("hello")).unwrap();
    assert_eq!(durable_records(&fs, 1).len(), 2);
}

#[test]
fn a_deferred_record_waits_for_the_next_sync() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(title("first")).unwrap();
    assert_eq!(durable_records(&fs, 1).len(), 1);

    writer.sync_pending().unwrap();
    assert_eq!(durable_records(&fs, 1).len(), 2);

    writer.append(title("second")).unwrap();
    writer.append(input("hello")).unwrap();
    assert_eq!(
        durable_records(&fs, 1).len(),
        4,
        "a sync covers what precedes it"
    );
}

#[test]
fn syncing_with_nothing_pending_touches_nothing() {
    let fs = new_fs();
    let mut writer = create(&fs);
    fs.plan(usize::MAX, Fault::Fail);
    writer.sync_pending().unwrap();
    assert_eq!(fs.steps(), 0);
}

#[test]
fn seq_is_continuous_and_the_returned_line_is_the_file_line() {
    let fs = new_fs();
    let mut writer = create(&fs);
    for seq in 2..6 {
        let appended = writer.append(title("t")).unwrap();
        assert_eq!(appended.seq, Seq(seq));
        let text = String::from_utf8(file(&fs, 1)).unwrap();
        assert_eq!(text.lines().last(), Some(appended.line.as_str()));
        let read: Record = serde_json::from_str(&appended.line).unwrap();
        assert_eq!(appended.record, read);
    }
}

#[test]
fn a_torn_write_leaves_a_prefix_without_a_newline_at_every_offset() {
    let probe = new_fs();
    let mut writer = create(&probe);
    let header_bytes = file(&probe, 1).len();
    let line = writer.append(input("hello")).unwrap().line;
    for keep in 0..=line.len() {
        let fs = new_fs();
        let mut writer = create(&fs);
        fs.plan(0, Fault::TornWrite(keep));
        assert!(matches!(
            writer.append(input("hello")),
            Err(WriteError::Damaged(_))
        ));
        let bytes = fs.crash(0).snapshot()[&layout().segment(1)].clone();
        assert_eq!(bytes.len(), header_bytes + keep);
        assert_eq!(bytes.last() == Some(&b'\n'), keep == 0, "kept {keep}");
    }
}

#[test]
fn a_failure_at_any_step_of_an_append_damages_the_writer() {
    for at in 0..3 {
        let fs = new_fs();
        let mut writer = create(&fs);
        fs.plan(at, Fault::Fail);
        assert!(matches!(
            writer.append(input("hello")),
            Err(WriteError::Damaged(_))
        ));
        assert!(writer.damage().is_some(), "step {at}");

        let bytes = file(&fs, 1);
        fs.plan(usize::MAX, Fault::Fail);
        assert!(matches!(
            writer.append(title("after")),
            Err(WriteError::Damaged(_))
        ));
        assert!(writer.sync_pending().is_err());
        assert!(writer.rotate().is_err());
        assert_eq!(file(&fs, 1), bytes, "a damaged writer appends nothing");
        assert_eq!(fs.steps(), 0, "a damaged writer touches nothing");
    }
}

#[test]
fn a_write_that_comes_up_short_damages_the_writer() {
    let fs = new_fs();
    let mut writer = create(&fs);
    fs.shorten_next_write(3);
    let error = writer.append(input("hello")).unwrap_err();
    assert!(matches!(error, WriteError::Damaged(reason) if reason.contains("expected")));
}

#[test]
fn a_failed_periodic_sync_damages_the_writer() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(title("t")).unwrap();
    fs.plan(0, Fault::Fail);
    assert!(writer.sync_pending().is_err());
    assert!(writer.damage().is_some());
}

#[test]
fn rotation_continues_seq_in_a_segment_the_closing_record_describes() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(title("before")).unwrap();
    writer.rotate().unwrap();
    assert_eq!(writer.next_seq(), Seq(5));
    let after = writer.append(input("after")).unwrap();
    assert_eq!(after.seq, Seq(5));

    let first = durable_records(&fs, 1);
    let RecordBody::SegmentClosed(closed) = &first.last().unwrap().body else {
        panic!("not closed");
    };
    assert_eq!(closed.next, Layout::segment_name(2));
    let second = durable_records(&fs, 2);
    assert_eq!(&second[0], closed.next_header.as_ref());
    assert_eq!(second[0].seq, Seq(4));
    let RecordBody::Header(header) = &second[0].body else {
        panic!("not a header");
    };
    assert_eq!(header.segment, 2);
    assert_eq!(header.first_seq, Seq(4));
    assert_eq!(header.previous, Some(Layout::segment_name(1)));
    assert_eq!(second[1].seq, Seq(5));
}

#[test]
fn a_crash_during_rotation_leaves_evidence_for_the_next_opener() {
    at_every_stop(
        |fs| {
            if let Ok(mut writer) = try_create(fs) {
                let _ = writer.rotate();
            }
        },
        |crashed| {
            let files = crashed.snapshot();
            let Some(successor) = files.get(&layout().segment(2)) else {
                return;
            };
            let first = String::from_utf8(files[&layout().segment(1)].clone()).unwrap();
            let closing: Record = serde_json::from_str(first.lines().last().unwrap()).unwrap();
            let RecordBody::SegmentClosed(closed) = closing.body else {
                panic!("a successor needs a durable closing record");
            };
            let line = std::str::from_utf8(successor).unwrap();
            let header: Record = serde_json::from_str(line).unwrap();
            assert_eq!(&header, closed.next_header.as_ref());
        },
    );
}

#[test]
fn a_failed_rotation_damages_the_writer() {
    let fs = new_fs();
    let mut writer = create(&fs);
    fs.plan(3, Fault::Fail);
    assert!(matches!(writer.rotate(), Err(WriteError::Damaged(_))));
    assert!(writer.damage().is_some());
}
