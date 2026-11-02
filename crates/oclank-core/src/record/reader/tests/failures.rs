//! A failure followed by a retry, with no crash in between: what a crash
//! sweep cannot see, because the page cache still holds everything.

use super::recovery::torn_session;
use super::*;

/// A closing record whose successor never appeared.
fn interrupted_rotation() -> SimFs {
    let fs = rotated_session();
    fs.remove_for_test(&layout().segment(2));
    fs
}

/// Everything an opener reported is durable as it stands, and so is a record
/// appended after it.
fn assert_durable(fs: &SimFs, mut opened: Opened, context: &str) {
    let seen = opened.records.clone();
    assert_eq!(reopen(&fs.crash(0)).records, seen, "{context}");
    let appended = opened.writer.append(input("after")).unwrap();
    drop(opened);
    let records = reopen(&fs.crash(0)).records;
    assert!(
        records.iter().any(|record| record.seq == appended.seq),
        "{context}: a synced record was lost"
    );
}

/// Fails each step of an open in turn and retries without a crash.
fn at_every_failure(arrange: impl Fn() -> SimFs) {
    for at in 0.. {
        let fs = arrange();
        fs.plan(at, Fault::Fail);
        let first = try_open(&fs);
        if fs.steps() <= at {
            return;
        }
        let opened = first
            .or_else(|_| try_open(&fs))
            .unwrap_or_else(|error| panic!("step {at} failed, and a retry did not open: {error}"));
        assert_durable(&fs, opened, &format!("step {at} failed"));
    }
}

#[test]
fn a_retry_after_any_failed_step_of_an_open_leaves_everything_durable() {
    at_every_failure(|| session(2));
    at_every_failure(|| torn_session(5));
    at_every_failure(interrupted_rotation);
}

/// Fails each step of `action` on a live writer, then reopens without a crash.
fn at_every_writer_failure(action: impl Fn(&mut Writer)) {
    for at in 0.. {
        let fs = session(1);
        let mut writer = reopen(&fs).writer;
        fs.plan(at, Fault::Fail);
        action(&mut writer);
        drop(writer);
        if fs.steps() <= at {
            return;
        }
        let opened = reopen(&fs);
        assert_durable(&fs, opened, &format!("step {at} failed"));
    }
}

#[test]
fn a_failed_rotation_reopened_without_a_crash_leaves_everything_durable() {
    at_every_writer_failure(|writer| {
        let _ = writer.rotate();
    });
}

#[test]
fn a_failed_append_reopened_without_a_crash_leaves_everything_durable() {
    at_every_writer_failure(|writer| {
        let _ = writer.append(input("failing"));
    });
}

#[test]
fn a_failed_deferred_sync_reopened_without_a_crash_leaves_everything_durable() {
    at_every_writer_failure(|writer| {
        let _ = writer.append(title("deferred"));
        let _ = writer.sync_pending();
    });
}

#[test]
fn a_session_directory_that_cannot_be_synced_refuses_an_interrupted_rotation() {
    let fs = interrupted_rotation();
    fs.fail_syncs_of(layout().dir(), std::io::ErrorKind::Other);
    assert!(try_open(&fs).is_err());
    assert!(try_open(&fs).is_err(), "existing proves nothing on a retry");
}

#[test]
fn a_finished_repair_is_made_durable_before_its_marker_goes() {
    for at in 0.. {
        let fs = torn_session(5);
        fs.plan(at, Fault::Fail);
        let first = try_open(&fs);
        if fs.steps() <= at {
            return;
        }
        drop(first);
        // No append follows, so nothing else could sync the record.
        drop(try_open(&fs));
        let records = reopen(&fs.crash(0)).records;
        assert_eq!(repairs(&records), 1, "step {at} failed");
        assert_eq!(inputs(&records), ["input 0"], "step {at} failed");
    }
}

/// A repair whose record reached the file but whose sync failed, with its
/// marker still in place: the record is in the page cache and nowhere else.
fn repair_awaiting_its_sync() -> SimFs {
    for at in 0.. {
        let fs = torn_session(5);
        fs.plan(at, Fault::Fail);
        drop(try_open(&fs));
        let unsynced = fs.crash(0).snapshot()[&layout().segment(1)] != file(&fs, 1);
        if unsynced && fs.snapshot().contains_key(&layout().repair_marker()) {
            let text = String::from_utf8_lossy(&file(&fs, 1)).into_owned();
            if text
                .lines()
                .last()
                .is_some_and(|l| l.contains("\"type\":\"repair\""))
            {
                return fs;
            }
        }
        assert!(fs.steps() > at, "no step leaves a repair awaiting its sync");
    }
    unreachable!("the loop returns or panics")
}

#[test]
fn a_crash_at_any_step_of_finishing_a_repair_keeps_its_evidence() {
    for at in 0.. {
        let fs = repair_awaiting_its_sync();
        fs.plan(at, Fault::Stop);
        drop(try_open(&fs));
        let records = reopen(&fs.crash(0)).records;
        assert_eq!(repairs(&records), 1, "stopped at step {at}");
        if !fs.is_stopped() {
            return;
        }
    }
}
