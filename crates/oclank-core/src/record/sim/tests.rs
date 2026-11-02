use std::path::Path;

use super::*;

#[test]
fn a_crash_keeps_only_what_was_synced() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    let path = dir.join("f");
    let mut file = fs.create(&path).unwrap();
    file.write_all(b"synced").unwrap();
    file.sync_data().unwrap();
    assert!(
        fs.crash(0).snapshot().is_empty(),
        "the name was never synced"
    );

    fs.sync_dir(dir).unwrap();
    file.write_all(b"-unsynced").unwrap();
    assert_eq!(fs.crash(0).snapshot()[&path], b"synced");
    assert_eq!(fs.crash(3).snapshot()[&path], b"synced-un");
}

#[test]
fn a_rename_survives_a_crash_only_after_its_directory_sync() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    fs.put(&dir.join("a"), b"x");
    fs.rename(&dir.join("a"), &dir.join("b")).unwrap();
    assert!(fs.crash(0).snapshot().contains_key(&dir.join("a")));
    fs.sync_dir(dir).unwrap();
    let after = fs.crash(0).snapshot();
    assert!(after.contains_key(&dir.join("b")));
    assert!(!after.contains_key(&dir.join("a")));
}

#[test]
fn a_planned_stop_fails_that_step_and_every_later_one() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.plan(1, Fault::Stop);
    let mut file = fs.create(path).unwrap();
    assert!(file.write_all(b"x").is_err());
    assert!(fs.is_stopped());
    assert!(file.sync_data().is_err());
    assert_eq!(fs.steps(), 2, "steps stop counting with the process");
}

#[test]
fn a_planned_failure_passes_and_later_steps_work() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.plan(1, Fault::Fail);
    let mut file = fs.create(path).unwrap();
    assert!(file.write_all(b"x").is_err());
    assert!(file.write_all(b"y").is_ok());
    assert_eq!(fs.snapshot()[path], b"y");
}

#[test]
fn a_torn_write_persists_a_prefix_and_ends_the_process() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    let path = dir.join("f");
    let mut file = fs.create(&path).unwrap();
    fs.sync_dir(dir).unwrap();
    fs.plan(0, Fault::TornWrite(2));
    assert!(file.write_all(b"abcdef").is_err());
    assert!(fs.is_stopped());
    assert_eq!(fs.crash(0).snapshot()[&path], b"ab");
}

#[test]
fn a_lock_excludes_until_its_guard_drops_and_never_survives_a_crash() {
    let fs = SimFs::new();
    let path = Path::new("/d/lock");
    let guard = fs.try_lock(path, "pid 1").unwrap();
    let LockAttempt::Busy { owner } = fs.try_lock(path, "pid 2").unwrap() else {
        panic!("the lock is held");
    };
    assert_eq!(owner, "pid 1");
    assert!(matches!(
        fs.crash(0).try_lock(path, "pid 3").unwrap(),
        LockAttempt::Held(_)
    ));
    drop(guard);
    assert!(matches!(
        fs.try_lock(path, "pid 2").unwrap(),
        LockAttempt::Held(_)
    ));
}

#[test]
fn creating_over_a_durable_file_keeps_its_name_and_loses_it_only_when_synced() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.put(path, b"old");
    let mut file = fs.create(path).unwrap();
    assert_eq!(fs.snapshot()[path], b"");
    assert_eq!(
        fs.crash(0).snapshot()[path],
        b"old",
        "emptying was not synced"
    );
    file.write_all(b"new").unwrap();
    file.sync_data().unwrap();
    assert_eq!(
        fs.crash(0).snapshot()[path],
        b"new",
        "no directory sync is needed"
    );
}

#[test]
fn a_handle_sees_the_file_another_create_emptied() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    let mut first = fs.create(path).unwrap();
    first.write_all(b"old").unwrap();
    fs.create(path).unwrap();
    assert_eq!(first.size().unwrap(), 0);
}

#[test]
fn a_new_directory_loses_its_files_until_its_own_name_is_synced() {
    let fs = SimFs::new();
    let parent = Path::new("/data");
    let dir = parent.join("sessions");
    let path = dir.join("f");
    fs.put_dir(parent);
    fs.create_dir(&dir).unwrap();
    let mut file = fs.create(&path).unwrap();
    file.write_all(b"x").unwrap();
    file.sync_data().unwrap();
    fs.sync_dir(&dir).unwrap();
    assert!(
        fs.crash(0).snapshot().is_empty(),
        "the parent was never synced"
    );

    fs.sync_dir(parent).unwrap();
    assert_eq!(fs.crash(0).snapshot()[&path], b"x");
}

#[test]
fn reads_listings_and_locks_take_faults_like_any_other_effect() {
    let path = Path::new("/d/f");
    let lock = Path::new("/d/lock");
    for at in 0..3 {
        let fs = SimFs::new();
        fs.put(path, b"x");
        fs.plan(at, Fault::Fail);
        let outcomes = [
            fs.read(path).is_err(),
            fs.list(Path::new("/d")).is_err(),
            fs.try_lock(lock, "pid 1").is_err(),
        ];
        let failed = outcomes.iter().filter(|failed| **failed).count();
        assert_eq!(failed, 1, "step {at}");
        assert!(outcomes[at], "step {at}");
    }
}

#[test]
fn a_stopped_process_can_neither_read_nor_take_a_lock() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.put(path, b"x");
    fs.plan(0, Fault::Stop);
    assert!(fs.read(path).is_err());
    assert!(fs.list(Path::new("/d")).is_err());
    assert!(fs.try_lock(Path::new("/d/lock"), "pid 1").is_err());
}

#[test]
fn a_directory_under_a_lost_directory_is_lost_with_it() {
    let fs = SimFs::new();
    let root = Path::new("/data");
    let parent = root.join("a");
    let child = parent.join("b");
    fs.put_dir(root);
    fs.create_dir(&parent).unwrap();
    fs.create_dir(&child).unwrap();
    fs.sync_dir(&parent).unwrap();
    assert_eq!(fs.list(&parent).unwrap().len(), 1);
    assert!(
        fs.crash(0).list(&parent).unwrap().is_empty(),
        "the parent's own name was never synced"
    );

    fs.sync_dir(root).unwrap();
    assert_eq!(fs.crash(0).list(&parent).unwrap().len(), 1);
}

#[test]
fn a_lock_file_shows_its_owner_while_held_and_afterwards() {
    let fs = SimFs::new();
    let path = Path::new("/d/lock");
    let guard = fs.try_lock(path, "pid 1").unwrap();
    assert_eq!(fs.read(path).unwrap(), b"pid 1");
    drop(guard);
    assert_eq!(fs.read(path).unwrap(), b"pid 1", "stale contents stay");
    let _guard = fs.try_lock(path, "pid 2").unwrap();
    assert_eq!(fs.read(path).unwrap(), b"pid 2");
}

#[test]
fn a_root_directory_is_never_lost() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    let path = dir.join("f");
    fs.create_dir(dir).unwrap();
    let mut file = fs.create(&path).unwrap();
    file.write_all(b"x").unwrap();
    file.sync_data().unwrap();
    fs.sync_dir(dir).unwrap();
    fs.sync_dir(Path::new("/")).unwrap();
    assert_eq!(fs.crash(0).snapshot()[&path], b"x");
}

#[test]
#[should_panic(expected = "a write fault planned on another effect")]
fn a_torn_write_planned_on_another_effect_is_refused() {
    let fs = SimFs::new();
    fs.plan(0, Fault::TornWrite(1));
    let _ = fs.sync_dir(Path::new("/d"));
}

#[test]
fn creating_a_directory_reports_what_the_real_call_reports() {
    let fs = SimFs::new();
    let kind = |result: io::Result<()>| result.unwrap_err().kind();
    assert_eq!(
        kind(fs.create_dir(Path::new("/a/b"))),
        io::ErrorKind::NotFound
    );
    fs.create_dir(Path::new("/a")).unwrap();
    fs.create_dir(Path::new("/a/b")).unwrap();
    assert_eq!(
        kind(fs.create_dir(Path::new("/a/b"))),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(fs.create_dir(Path::new("/"))),
        io::ErrorKind::AlreadyExists
    );
}

#[test]
fn a_shortened_write_keeps_a_prefix_and_reports_success() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    let mut file = fs.create(path).unwrap();
    fs.shorten_next_write(2);
    file.write_all(b"abcdef").unwrap();
    file.write_all(b"gh").unwrap();
    assert_eq!(fs.snapshot()[path], b"abgh");
}
