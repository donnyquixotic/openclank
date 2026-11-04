//! Capture ownership during payload collection and recovery.

use std::collections::BTreeSet;

use super::*;

fn stream(state: CaptureState, retained: u64) -> CaptureStream {
    CaptureStream {
        state,
        bytes_total: 2,
        bytes_retained: retained,
    }
}

fn captured(capture: Option<Capture>, status: ToolStatus) -> SimFs {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer
        .append(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(9),
            status,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: Spill::Inline(String::new()),
            capture,
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }))
        .unwrap();
    writer.sync_pending().unwrap();
    drop(writer);
    for name in [
        "9-stdout",
        "9-stderr",
        "9-stdout.pending",
        "9-stderr.pending",
        "10-stdout",
        "10-stderr.pending",
    ] {
        fs.put(&layout().payloads().join(name), b"x");
    }
    fs
}

fn assert_kept(fs: &SimFs, expected: &[&str]) {
    let payloads = layout().payloads();
    let actual: BTreeSet<_> = fs
        .snapshot()
        .into_keys()
        .filter(|path| path.parent() == Some(payloads.as_path()))
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let expected: BTreeSet<_> = expected.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(actual, expected);
}

#[test]
fn each_positive_stream_is_owned_independently_of_capture_or_tool_status() {
    for state in [
        CaptureState::Complete,
        CaptureState::Sampled,
        CaptureState::Failed,
    ] {
        for status in [ToolStatus::Ok, ToolStatus::Error, ToolStatus::Cancelled] {
            for (stdout, stderr, expected) in [
                (1, 0, &["9-stdout"][..]),
                (0, 1, &["9-stderr"][..]),
                (1, 1, &["9-stdout", "9-stderr"][..]),
                (0, 0, &[][..]),
            ] {
                let capture = Capture {
                    stdout: stream(state, stdout),
                    stderr: stream(state, stderr),
                };
                let fs = captured(Some(capture), status);
                let opened = reopen(&fs);
                let RecordBody::ToolOutcome(outcome) = &opened.records[1].body else {
                    panic!("outcome fixture");
                };
                assert_eq!(outcome.capture, Some(capture));
                assert_eq!(outcome.status, status);
                drop(opened);
                assert_kept(&fs, expected);
                drop(reopen(&fs.crash(0)));
                assert_kept(&fs.crash(0), expected);
            }
        }
    }
}

#[test]
fn absent_or_torn_capture_outcomes_own_no_payloads() {
    let fs = captured(None, ToolStatus::Ok);
    drop(reopen(&fs));
    assert_kept(&fs, &[]);

    let capture = Capture {
        stdout: stream(CaptureState::Complete, 1),
        stderr: stream(CaptureState::Complete, 1),
    };
    let fs = captured(Some(capture), ToolStatus::Ok);
    let mut bytes = file(&fs, 1);
    bytes.truncate(bytes.len() - 5);
    fs.put(&layout().segment(1), &bytes);
    let opened = reopen(&fs);
    assert!(opened.repaired);
    assert!(
        !opened
            .records
            .iter()
            .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
    );
    drop(opened);
    assert_kept(&fs, &[]);
    assert_kept(&fs.crash(0), &[]);
}

#[test]
fn capture_ownership_survives_each_failed_or_stopped_open_step() {
    for stop in [false, true] {
        for at in 0.. {
            let fs = captured(
                Some(Capture {
                    stdout: stream(CaptureState::Failed, 1),
                    stderr: stream(CaptureState::Failed, 0),
                }),
                ToolStatus::Error,
            );
            fs.plan(at, if stop { Fault::Stop } else { Fault::Fail });
            drop(try_open(&fs));
            if fs.steps() <= at {
                break;
            }
            for keep in [0, usize::MAX] {
                let crashed = fs.crash(keep);
                drop(reopen(&crashed));
                assert_kept(&crashed, &["9-stdout"]);
                assert_kept(&crashed.crash(0), &["9-stdout"]);
                drop(reopen(&crashed));
                assert_kept(&crashed, &["9-stdout"]);
            }
            if !stop {
                drop(reopen(&fs));
                assert_kept(&fs, &["9-stdout"]);
                assert_kept(&fs.crash(0), &["9-stdout"]);
            }
        }
    }
}

#[test]
fn refused_sessions_leave_capture_candidates_untouched() {
    let capture = Capture {
        stdout: stream(CaptureState::Failed, 1),
        stderr: stream(CaptureState::Failed, 0),
    };
    let fs = captured(Some(capture), ToolStatus::Ok);
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let header = text.lines().next().unwrap();
    fs.put(
        &layout().segment(1),
        format!("{header}\nnot json\n").as_bytes(),
    );
    assert_refused_unchanged(&fs, is_corrupt);

    let fs = captured(Some(capture), ToolStatus::Ok);
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let newer = text.replacen("\"schema\":1", "\"schema\":2", 1);
    fs.put(&layout().segment(1), newer.as_bytes());
    assert_refused_unchanged(&fs, is_newer);
}
