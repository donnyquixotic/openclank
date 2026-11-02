use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use crate::record::sim::{Fault, SimFs};
use crate::record::*;
use crate::redact::Redactor;

mod failures;
mod recovery;
mod validation;

fn layout() -> Layout {
    Layout::new(PathBuf::from("/data/sessions/s"))
}

fn new_fs() -> SimFs {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    fs
}

fn try_open(fs: &SimFs) -> Result<Opened, OpenError> {
    open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout())
}

fn reopen(fs: &SimFs) -> Opened {
    try_open(fs).unwrap()
}

fn start(fs: &SimFs) -> Result<Writer, WriteError> {
    Writer::create(
        Arc::new(fs.clone()),
        Arc::new(Redactor::new()),
        layout(),
        NewSession {
            id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
            repository: "/work/proj".to_owned(),
            worktree: "/work/proj".to_owned(),
            branch: None,
            parent: None,
        },
    )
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

/// A session with `count` synced records after its header, closed cleanly.
fn session(count: usize) -> SimFs {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    for n in 0..count {
        writer.append(input(&format!("input {n}"))).unwrap();
    }
    fs
}

fn rotated_session() -> SimFs {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer.append(input("first")).unwrap();
    writer.rotate().unwrap();
    writer.append(input("second")).unwrap();
    fs
}

fn file(fs: &SimFs, segment: u32) -> Vec<u8> {
    fs.snapshot()[&layout().segment(segment)].clone()
}

fn without_lock(fs: &SimFs) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = fs.snapshot();
    files.remove(&layout().lock());
    files
}

fn seqs(records: &[Record]) -> Vec<u64> {
    records.iter().map(|record| record.seq.0).collect()
}

fn repairs(records: &[Record]) -> usize {
    let is_repair = |record: &&Record| matches!(record.body, RecordBody::Repair(_));
    records.iter().filter(is_repair).count()
}

/// What a torn line changes nothing about: every record but repairs.
fn inputs(records: &[Record]) -> Vec<String> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::UserInput(input) => Some(input.text.clone()),
            _ => None,
        })
        .collect()
}

fn assert_refused_unchanged(fs: &SimFs, expect: impl Fn(&OpenError) -> bool) {
    let before = without_lock(fs);
    let error = try_open(fs).err().expect("the session is refused");
    assert!(expect(&error), "{error}");
    assert_eq!(without_lock(fs), before, "a refused session stays as found");
}

fn is_corrupt(error: &OpenError) -> bool {
    matches!(error, OpenError::Corrupt { .. })
}

fn is_newer(error: &OpenError) -> bool {
    matches!(error, OpenError::NewerSchema { .. })
}

#[test]
fn a_clean_session_opens_and_continues_where_it_stopped() {
    let fs = session(2);
    let mut opened = reopen(&fs);
    assert_eq!(seqs(&opened.records), [1, 2, 3]);
    assert!(!opened.repaired);
    let next = opened.writer.append(input("more")).unwrap();
    assert_eq!(next.seq, Seq(4));
    drop(opened);
    assert_eq!(seqs(&reopen(&fs).records), [1, 2, 3, 4]);
}

#[test]
fn an_empty_directory_is_no_session() {
    let fs = new_fs();
    assert!(matches!(try_open(&fs), Err(OpenError::NoSession)));
}

#[test]
fn a_directory_that_is_not_there_is_no_session() {
    let fs = new_fs();
    fs.remove_dir_for_test(layout().dir());
    assert!(matches!(try_open(&fs), Err(OpenError::NoSession)));
}

#[test]
fn a_directory_with_only_a_partial_first_segment_is_no_session() {
    let fs = new_fs();
    fs.put(&layout().segment_tmp(1), b"{\"seq\":1");
    assert!(matches!(try_open(&fs), Err(OpenError::NoSession)));
}

#[test]
fn a_second_opener_is_refused_while_the_first_lives() {
    let fs = session(0);
    let held = reopen(&fs);
    let error = try_open(&fs).err().unwrap();
    assert!(matches!(&error, OpenError::InUse { owner } if owner.contains("pid")));
    drop(held);
    assert!(try_open(&fs).is_ok());
}

#[test]
fn a_dead_holder_leaves_no_lock_behind() {
    let fs = session(0);
    let _held = reopen(&fs);
    assert!(try_open(&fs.crash(0)).is_ok());
}

#[test]
fn a_final_line_that_is_complete_but_corrupt_is_refused() {
    let fs = session(1);
    let mut bytes = file(&fs, 1);
    bytes.extend_from_slice(b"{\"seq\":3,\"truncated\n");
    fs.put(&layout().segment(1), &bytes);
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_corrupt_line_inside_a_segment_is_refused_and_names_the_line() {
    let fs = session(2);
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines[1] = "not json";
    fs.put(&layout().segment(1), (lines.join("\n") + "\n").as_bytes());
    assert_refused_unchanged(&fs, |error| {
        matches!(error, OpenError::Corrupt { line: Some(2), .. })
    });
}

#[test]
fn an_unknown_record_type_is_refused() {
    let fs = session(1);
    let mut bytes = file(&fs, 1);
    bytes.extend_from_slice(b"{\"seq\":3,\"at\":\"t\",\"type\":\"from_the_future\"}\n");
    fs.put(&layout().segment(1), &bytes);
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_seq_gap_is_refused() {
    let fs = session(2);
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    fs.put(
        &layout().segment(1),
        format!("{}\n{}\n", lines[0], lines[2]).as_bytes(),
    );
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_segment_under_a_noncanonical_name_is_refused() {
    let fs = rotated_session();
    let successor = file(&fs, 2);
    fs.remove_for_test(&layout().segment(2));
    let stray = layout().dir().join("records-2.jsonl");
    fs.put(&stray, &successor[..5]);
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_newer_schema_is_named_before_a_noncanonical_file() {
    let fs = session(1);
    // Sorts ahead of the canonical name, so an early refusal would win.
    fs.put(&layout().dir().join("records-0000001.jsonl"), b"");
    let newer =
        String::from_utf8(file(&fs, 1))
            .unwrap()
            .replacen("\"schema\":1", "\"schema\":2", 1);
    fs.put(&layout().segment(1), newer.as_bytes());
    assert_refused_unchanged(&fs, is_newer);
}

#[test]
fn a_header_inside_a_segment_is_refused() {
    let fs = session(0);
    let line = file(&fs, 1);
    let second = String::from_utf8(line.clone())
        .unwrap()
        .replacen("\"seq\":1", "\"seq\":2", 1);
    fs.put(&layout().segment(1), &[line, second.into_bytes()].concat());
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_newer_segment_is_refused_before_anything_changes() {
    let fs = session(1);
    let newer =
        String::from_utf8(file(&fs, 1))
            .unwrap()
            .replacen("\"schema\":1", "\"schema\":2", 1);
    let mut bytes = newer.into_bytes();
    bytes.extend_from_slice(b"{\"seq\":3,\"to");
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker_tmp(), b"leftover");
    fs.put(&layout().payloads().join("9-args"), b"garbage");
    assert_refused_unchanged(&fs, is_newer);
}

#[test]
fn a_newer_schema_is_refused_whatever_else_the_line_carries() {
    for extra in [
        "\"next_header\":\"anything\"",
        "\"next_header\":7",
        "\"later\":[1]",
    ] {
        let fs = session(1);
        let replacement = format!("\"schema\":2,{extra}");
        let newer =
            String::from_utf8(file(&fs, 1))
                .unwrap()
                .replacen("\"schema\":1", &replacement, 1);
        let mut bytes = newer.into_bytes();
        bytes.extend_from_slice(b"{\"seq\":3,\"to");
        fs.put(&layout().segment(1), &bytes);
        fs.put(&layout().payloads().join("9-args"), b"garbage");
        assert_refused_unchanged(&fs, is_newer);
    }
}

#[test]
fn a_closing_record_naming_a_newer_header_is_refused_whatever_else_it_carries() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer.rotate().unwrap();
    drop(writer);
    fs.remove_for_test(&layout().segment(2));
    let closed = String::from_utf8(file(&fs, 1)).unwrap();
    let last = closed.lines().last().unwrap();
    let newer = last.replacen("\"schema\":1", "\"schema\":2,\"next_header\":3", 1);
    fs.put(
        &layout().segment(1),
        closed.replace(last, &newer).as_bytes(),
    );
    assert_refused_unchanged(&fs, is_newer);
}

#[test]
fn a_newer_successor_named_by_a_closing_record_is_refused() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer.rotate().unwrap();
    drop(writer);
    fs.remove_for_test(&layout().segment(2));
    let closed = String::from_utf8(file(&fs, 1)).unwrap();
    let last = closed.lines().last().unwrap();
    let newer = last.replacen("\"schema\":1", "\"schema\":2", 1);
    fs.put(
        &layout().segment(1),
        closed.replace(last, &newer).as_bytes(),
    );
    assert_refused_unchanged(&fs, is_newer);
}

#[test]
fn a_newer_temporary_segment_is_refused() {
    let fs = session(1);
    let newer =
        String::from_utf8(file(&fs, 1))
            .unwrap()
            .replacen("\"schema\":1", "\"schema\":2", 1);
    fs.put(&layout().segment_tmp(2), newer.as_bytes());
    assert_refused_unchanged(&fs, is_newer);
}

#[test]
fn an_older_segment_is_read_and_continued_in_a_new_one_at_this_schema() {
    let fs = session(1);
    let older =
        String::from_utf8(file(&fs, 1))
            .unwrap()
            .replacen("\"schema\":1", "\"schema\":0", 1);
    fs.put(&layout().segment(1), older.as_bytes());

    let mut opened = reopen(&fs);
    assert_eq!(inputs(&opened.records), ["input 0"]);
    let last = opened.records.last().unwrap().seq;
    assert_eq!(
        opened.writer.next_seq(),
        Seq(last.0 + 3),
        "past the closing record and the new header"
    );
    opened.writer.append(input("later")).unwrap();
    drop(opened);

    let bytes = file(&fs, 1);
    assert_eq!(
        bytes[..older.len()],
        *older.as_bytes(),
        "an old segment stays"
    );
    let successor: Record = serde_json::from_str(
        String::from_utf8(file(&fs, 2))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let RecordBody::Header(header) = successor.body else {
        panic!("not a header");
    };
    assert_eq!(header.schema, SCHEMA);
    assert_eq!(inputs(&reopen(&fs).records), ["input 0", "later"]);
}

#[test]
fn unreferenced_payloads_are_deleted_and_referenced_ones_kept() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    let text = "x".repeat(MAX_INLINE_BYTES + 1);
    writer
        .append(RecordBody::ModelOutput(ModelOutput {
            op: Seq(2),
            attempt: 1,
            content: vec![StoredBlock::Text {
                text: Spill::Inline(text),
            }],
            partial: false,
            truncated_output: false,
        }))
        .unwrap();
    writer.sync_pending().unwrap();
    drop(writer);
    let kept = layout().payloads().join("2-block-0");
    let orphan = layout().payloads().join("3-block-0");
    fs.put(&orphan, b"from a crash");
    reopen(&fs);
    let files = fs.snapshot();
    assert!(files.contains_key(&kept));
    assert!(!files.contains_key(&orphan));
    assert!(
        !fs.crash(0).snapshot().contains_key(&orphan),
        "a deleted payload stays deleted through a crash"
    );
}

#[test]
fn captured_output_survives_while_its_outcome_exists() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    let stream = CaptureStream {
        state: CaptureState::Complete,
        bytes_total: 1,
        bytes_retained: 1,
    };
    writer
        .append(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(9),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: Spill::Inline(String::new()),
            capture: Some(Capture {
                stdout: stream,
                stderr: stream,
            }),
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }))
        .unwrap();
    writer.sync_pending().unwrap();
    drop(writer);
    let stdout = layout().payloads().join("9-stdout");
    fs.put(&stdout, b"x");
    reopen(&fs);
    assert!(fs.snapshot().contains_key(&stdout));
}

#[test]
fn a_missing_payload_directory_comes_back_so_a_spill_can_work() {
    let fs = new_fs();
    fs.put_dir(&layout().payloads());
    drop(start(&fs).unwrap());
    fs.remove_dir_for_test(&layout().payloads());

    let mut opened = reopen(&fs);
    let text = "x".repeat(MAX_INLINE_BYTES + 1);
    let spilled = opened.writer.append(RecordBody::ModelOutput(ModelOutput {
        op: Seq(2),
        attempt: 1,
        content: vec![StoredBlock::Text {
            text: Spill::Inline(text),
        }],
        partial: false,
        truncated_output: false,
    }));
    assert!(spilled.is_ok());
}

#[test]
fn a_failed_read_is_an_error_and_changes_nothing() {
    let fs = session(1);
    let before = without_lock(&fs);
    fs.plan(2, Fault::Fail);
    assert!(matches!(try_open(&fs), Err(OpenError::Io(_))));
    assert_eq!(without_lock(&fs), before);
}
