//! Crashes during a repair, during a rotation, and anywhere at all.

use super::*;

fn final_line_len(fs: &SimFs, segment: u32) -> usize {
    let bytes = file(fs, segment);
    let text = String::from_utf8(bytes).unwrap();
    text.lines().last().unwrap().len() + 1
}

fn torn_session(cut: usize) -> SimFs {
    let fs = session(2);
    let mut bytes = file(&fs, 1);
    bytes.truncate(bytes.len() - cut);
    fs.put(&layout().segment(1), &bytes);
    fs
}

/// Stops `step` at each effect in turn and hands every crash to `check`, at
/// both extremes of what may survive unsynced.
fn at_every_stop(arrange: impl Fn() -> SimFs, step: impl Fn(&SimFs), check: impl Fn(&SimFs)) {
    for at in 0.. {
        let fs = arrange();
        fs.plan(at, Fault::Stop);
        step(&fs);
        check(&fs.crash(0));
        check(&fs.crash(usize::MAX));
        if !fs.is_stopped() {
            assert!(at > 0, "the step ran no effects");
            return;
        }
    }
}

/// A closing record whose successor never appeared.
fn interrupted_rotation() -> SimFs {
    let fs = rotated_session();
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    fs.remove_for_test(&layout().segment(2));
    fs.put(&layout().segment(1), text.as_bytes());
    fs
}

/// Fails each step of an open in turn, retries without a crash, appends, and
/// checks that a crash keeps what the retry reported as durable.
fn at_every_failure(arrange: impl Fn() -> SimFs) {
    for at in 0.. {
        let fs = arrange();
        fs.plan(at, Fault::Fail);
        let first = try_open(&fs);
        if fs.steps() <= at {
            return;
        }
        if let Ok(mut opened) = first.or_else(|_| try_open(&fs)) {
            let appended = opened.writer.append(input("after")).unwrap();
            drop(opened);
            let crashed = fs.crash(0);
            let records = reopen(&crashed).records;
            assert!(
                records.iter().any(|record| record.seq == appended.seq),
                "step {at} failed, and a synced record was lost"
            );
        }
    }
}

#[test]
fn a_retry_after_any_failed_step_of_an_open_leaves_records_durable() {
    at_every_failure(|| session(2));
    at_every_failure(|| torn_session(5));
    at_every_failure(interrupted_rotation);
}

#[test]
fn a_session_directory_that_cannot_be_synced_refuses_an_interrupted_rotation() {
    let fs = interrupted_rotation();
    fs.fail_syncs_of(layout().dir(), std::io::ErrorKind::Other);
    assert!(try_open(&fs).is_err());
    assert!(try_open(&fs).is_err(), "existing proves nothing on a retry");
}

#[test]
fn a_tail_torn_at_any_byte_is_removed_once_and_reported() {
    let line = final_line_len(&session(2), 1);
    for cut in 1..line {
        let fs = torn_session(cut);
        let opened = reopen(&fs);
        assert!(opened.repaired, "cut {cut}");
        assert_eq!(inputs(&opened.records), ["input 0"], "cut {cut}");
        let RecordBody::Repair(repair) = &opened.records.last().unwrap().body else {
            panic!("not a repair");
        };
        assert_eq!(repair.dropped_bytes, (line - cut) as u64);
        drop(opened);

        let again = reopen(&fs);
        assert!(!again.repaired);
        assert_eq!(repairs(&again.records), 1);
        assert_eq!(seqs(&again.records), [1, 2, 3]);
    }
}

#[test]
fn a_repair_quotes_at_most_200_characters_of_what_it_dropped() {
    let fs = session(0);
    let mut bytes = file(&fs, 1);
    bytes.extend_from_slice("é".repeat(1000).as_bytes());
    fs.put(&layout().segment(1), &bytes);
    let opened = reopen(&fs);
    let RecordBody::Repair(repair) = &opened.records[1].body else {
        panic!("not a repair");
    };
    assert_eq!(repair.dropped_bytes, 2000);
    assert_eq!(repair.dropped_prefix.chars().count(), 200);
}

#[test]
fn a_credential_in_a_dropped_tail_is_not_quoted() {
    let shaped = concat!("sk-", "abcdefghijklmnopqrstuvwxyz0123");
    let fs = session(0);
    let mut bytes = file(&fs, 1);
    bytes.extend_from_slice(format!("{{\"seq\":2,\"text\":\"{shaped} ").as_bytes());
    fs.put(&layout().segment(1), &bytes);
    let opened = reopen(&fs);
    let RecordBody::Repair(repair) = &opened.records[1].body else {
        panic!("not a repair");
    };
    assert!(repair.dropped_prefix.contains("[REDACTED:api-key]"));
    drop(opened);
    let found = file(&fs, 1)
        .windows(shaped.len())
        .any(|w| w == shaped.as_bytes());
    assert!(!found, "the dropped credential left no trace");
}

#[test]
fn a_repair_written_short_fails_and_a_later_open_finishes_it() {
    for passing in 0..2 {
        let fs = torn_session(5);
        fs.shorten_write_after(passing);
        assert!(matches!(try_open(&fs), Err(OpenError::Io(_))), "{passing}");
        let records = reopen(&fs).records;
        assert_eq!(repairs(&records), 1, "{passing}");
        assert_eq!(seqs(&records), [1, 2, 3], "{passing}");
    }
}

#[test]
fn a_crash_at_any_step_of_a_repair_is_replayed_to_one_repair() {
    at_every_stop(
        || torn_session(5),
        |fs| drop(try_open(fs)),
        |crashed| {
            let records = reopen(crashed).records;
            assert_eq!(inputs(&records), ["input 0"]);
            assert_eq!(repairs(&records), 1);
            assert_eq!(seqs(&records), [1, 2, 3]);
            assert!(!crashed.snapshot().contains_key(&layout().repair_marker()));
            assert!(
                !crashed
                    .snapshot()
                    .contains_key(&layout().repair_marker_tmp())
            );
        },
    );
}

fn marker(offset: u64, expected_seq: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "segment": 1,
        "offset": offset,
        "dropped_bytes": 4,
        "dropped_prefix": "torn",
        "expected_seq": expected_seq,
    }))
    .unwrap()
}

#[test]
fn a_torn_marker_tmp_is_deleted_unread_and_the_tail_repaired_normally() {
    let fs = torn_session(5);
    fs.put(&layout().repair_marker_tmp(), b"{\"segme");
    let opened = reopen(&fs);
    assert_eq!(repairs(&opened.records), 1);
    assert!(!fs.snapshot().contains_key(&layout().repair_marker_tmp()));
}

#[test]
fn a_marker_over_a_finished_repair_is_deleted_and_nothing_is_cut() {
    let fs = session(1);
    let offset = file(&fs, 1).len() as u64;
    let line = serde_json::to_string(&Record {
        seq: Seq(3),
        at: "2026-11-03T09:00:00.000Z".to_owned(),
        body: RecordBody::Repair(Repair {
            dropped_bytes: 4,
            dropped_prefix: "torn".to_owned(),
        }),
        redacted: false,
    })
    .unwrap();
    let bytes = [file(&fs, 1), line.into_bytes(), b"\n".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker(), &marker(offset, 3));

    let opened = reopen(&fs);
    assert_eq!(repairs(&opened.records), 1);
    assert!(opened.repaired);
    drop(opened);
    assert_eq!(file(&fs, 1), bytes, "a finished repair is never truncated");
    assert!(!fs.snapshot().contains_key(&layout().repair_marker()));
}

#[test]
fn a_marker_over_a_torn_repair_cuts_it_and_writes_it_again() {
    let fs = session(1);
    let offset = file(&fs, 1).len() as u64;
    let bytes = [file(&fs, 1), b"{\"seq\":3,\"at\":".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker(), &marker(offset, 3));
    let records = reopen(&fs).records;
    assert_eq!(repairs(&records), 1);
    assert_eq!(seqs(&records), [1, 2, 3]);
}

#[test]
fn a_marker_past_the_end_of_its_segment_is_corruption() {
    let fs = session(1);
    let offset = file(&fs, 1).len() as u64 + 1;
    fs.put(&layout().repair_marker(), &marker(offset, 3));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_naming_a_missing_segment_is_corruption() {
    let fs = session(1);
    let bad = serde_json::to_vec(&json!({
        "segment": 7,
        "offset": 0,
        "dropped_bytes": 0,
        "dropped_prefix": "",
        "expected_seq": 3,
    }))
    .unwrap();
    fs.put(&layout().repair_marker(), &bad);
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_never_cuts_a_complete_record() {
    let fs = session(2);
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let offset = text.lines().next().unwrap().len() as u64 + 1;
    fs.put(&layout().repair_marker(), &marker(offset, 2));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_that_does_not_parse_is_corruption() {
    let fs = session(1);
    fs.put(&layout().repair_marker(), b"not json");
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_crash_at_any_step_of_a_rotation_opens_to_a_continuous_session() {
    at_every_stop(
        || session(1),
        |fs| {
            if let Ok(mut opened) = try_open(fs) {
                let _ = opened.writer.rotate();
            }
        },
        |crashed| {
            let mut opened = reopen(crashed);
            assert_eq!(inputs(&opened.records), ["input 0"]);
            let last = opened.records.last().unwrap().seq.0;
            let expected: Vec<u64> = (1..=last).collect();
            assert_eq!(seqs(&opened.records), expected);
            let next = opened.writer.append(input("after")).unwrap();
            assert_eq!(next.seq, Seq(last + 1));
        },
    );
}

#[test]
fn a_closed_segment_without_a_successor_is_completed_from_its_record() {
    let fs = rotated_session();
    let header = String::from_utf8(file(&fs, 2)).unwrap();
    let header = header.lines().next().unwrap().to_owned() + "\n";
    fs.remove_for_test(&layout().segment(2));
    let opened = reopen(&fs);
    assert_eq!(seqs(&opened.records), [1, 2, 3, 4]);
    drop(opened);
    assert_eq!(file(&fs, 2), header.into_bytes(), "written verbatim");
}

#[test]
fn an_empty_or_torn_successor_is_rewritten_from_the_closing_record() {
    for keep in [0, 12] {
        let fs = rotated_session();
        let whole = String::from_utf8(file(&fs, 2)).unwrap();
        let header = whole.lines().next().unwrap().to_owned() + "\n";
        fs.put(&layout().segment(2), &header.as_bytes()[..keep]);
        assert_eq!(seqs(&reopen(&fs).records), [1, 2, 3, 4], "kept {keep}");
        assert_eq!(file(&fs, 2), header.as_bytes());
    }
}

#[test]
fn a_leftover_temporary_segment_is_replaced_and_gone() {
    let fs = rotated_session();
    let whole = file(&fs, 2);
    fs.remove_for_test(&layout().segment(2));
    fs.put(&layout().segment_tmp(2), &whole[..5]);
    assert_eq!(seqs(&reopen(&fs).records), [1, 2, 3, 4]);
    assert!(!fs.snapshot().contains_key(&layout().segment_tmp(2)));
}

#[test]
fn a_successor_that_differs_from_the_closing_record_is_refused() {
    let fs = rotated_session();
    let changed = String::from_utf8(file(&fs, 2))
        .unwrap()
        .replacen("/work/proj", "/work/other", 1);
    fs.put(&layout().segment(2), changed.as_bytes());
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_successor_of_a_segment_that_never_closed_is_refused() {
    let fs = rotated_session();
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let last = text.lines().last().unwrap();
    fs.put(
        &layout().segment(1),
        text.replace(&format!("{last}\n"), "").as_bytes(),
    );
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_removed_middle_segment_is_refused() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer.rotate().unwrap();
    writer.rotate().unwrap();
    drop(writer);
    fs.remove_for_test(&layout().segment(2));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_missing_first_segment_is_refused() {
    let fs = rotated_session();
    fs.remove_for_test(&layout().segment(1));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_crash_anywhere_in_a_session_opens_with_every_synced_input() {
    let inputs_written = ["one", "two", "three"];
    at_every_stop(
        new_fs,
        |fs| {
            let Ok(mut writer) = start(fs) else {
                return;
            };
            let _ = writer.append(input(inputs_written[0]));
            let _ = writer.append(title("deferred"));
            let _ = writer.rotate();
            let _ = writer.append(input(inputs_written[1]));
            let _ = writer.append(input(inputs_written[2]));
        },
        |crashed| {
            if !crashed.snapshot().contains_key(&layout().segment(1)) {
                return;
            }
            let opened = reopen(crashed);
            let seen = inputs(&opened.records);
            assert_eq!(seen, inputs_written[..seen.len()], "a prefix, in order");
            let last = opened.records.last().unwrap().seq.0;
            let expected: Vec<u64> = (1..=last).collect();
            assert_eq!(seqs(&opened.records), expected);
        },
    );
}
