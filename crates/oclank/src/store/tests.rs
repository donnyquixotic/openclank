use std::env;
use std::time::Duration;

use oclank_core::record::SessionId;

use super::*;

fn at(millis: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis)
}

#[test]
fn timestamps_are_rfc_3339_utc_with_milliseconds() {
    assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    assert_eq!(timestamp(at(1_793_696_400_123)), "2026-11-03T09:00:00.123Z");
    assert_eq!(timestamp(at(1_709_251_199_999)), "2024-02-29T23:59:59.999Z");
    assert_eq!(timestamp(at(951_868_800_000)), "2000-03-01T00:00:00.000Z");
    assert_eq!(
        timestamp(UNIX_EPOCH - Duration::from_secs(1)),
        "1970-01-01T00:00:00.000Z"
    );
}

/// A fresh directory under the system's temporary directory.
fn scratch() -> PathBuf {
    let dir = env::temp_dir().join(format!("oclank-store-{}", SessionId::generate()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn files_are_created_appended_cut_renamed_listed_and_removed() {
    let dir = scratch();
    let effects = FileSystem;
    let sub = dir.join("sub");
    effects.create_dir(&sub).unwrap();
    assert_eq!(
        effects.create_dir(&sub).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        effects
            .create_dir(&dir.join("missing/child"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    let path = sub.join("a.tmp");
    fs::write(&path, b"old contents").unwrap();
    let mut file = effects.create(&path).unwrap();
    file.write_all(b"one\n").unwrap();
    file.write_all(b"two\n").unwrap();
    file.sync_data().unwrap();
    assert_eq!(file.size().unwrap(), 8);
    file.truncate(4).unwrap();
    // Appending after a cut writes at the new end, never past it.
    file.write_all(b"three\n").unwrap();
    drop(file);
    let mut again = effects.open_append(&path).unwrap();
    again.write_all(b"four\n").unwrap();
    drop(again);
    let renamed = sub.join("a");
    effects.rename(&path, &renamed).unwrap();
    effects.sync_dir(&sub).unwrap();
    assert_eq!(effects.read(&renamed).unwrap(), b"one\nthree\nfour\n");
    assert_eq!(effects.list(&sub).unwrap(), [OsString::from("a")]);
    effects.remove(&renamed).unwrap();
    assert_eq!(
        effects.read(&renamed).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_held_lock_reports_its_owner_and_frees_when_dropped() {
    let dir = scratch();
    let path = dir.join("lock");
    let effects = FileSystem;
    let LockAttempt::Held(guard) = effects.try_lock(&path, "pid 1 since then").unwrap() else {
        panic!("a free lock was busy");
    };
    let LockAttempt::Busy { owner } = effects.try_lock(&path, "pid 2").unwrap() else {
        panic!("a held lock was taken again");
    };
    if cfg!(windows) {
        assert_eq!(owner, UNREADABLE_OWNER);
    } else {
        assert_eq!(owner, "pid 1 since then");
    }
    drop(guard);
    assert!(matches!(
        effects.try_lock(&path, "pid 2").unwrap(),
        LockAttempt::Held(_)
    ));
    fs::remove_dir_all(dir).unwrap();
}
