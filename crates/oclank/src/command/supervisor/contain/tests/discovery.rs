use std::fs;

use super::*;

fn fixture() -> crate::fixture::Scratch {
    crate::fixture::Scratch::created("contain-proc")
}

fn status(root: &std::path::Path, pid: i32, content: impl AsRef<[u8]>) {
    let entry = root.join(pid.to_string());
    fs::create_dir(&entry).unwrap();
    fs::write(entry.join("stat"), content).unwrap();
}

fn children(root: &std::path::Path) -> Result<Vec<Pid>, ContainmentError> {
    proc::children(
        root,
        Pid::from_raw(41),
        Instant::now() + BUDGET,
        Instant::now,
    )
}

#[test]
fn discovery_handles_comm_spaces_parentheses_and_only_returns_positive_direct_children() {
    let root = fixture();
    status(&root, 11, "11 (name with ) and spaces) S 41 0 0\n");
    status(&root, 12, "12 (another) Z 99 0 0\n");
    status(&root, 13, "13 (line\nbreak)) R 41 0 0\n");
    status(&root, 0, "0 (invalid target) S 41 0 0\n");
    status(&root, -7, "-7 (invalid target) S 41 0 0\n");
    status(&root, 15, b"15 (nonutf8 \xff ) name) S 41 0 0\n");
    status(&root, 16, b"16 (unrelated \xfe ) name) S 99 0 0\n");
    fs::create_dir(root.join("self")).unwrap();
    fs::create_dir(root.join("14")).unwrap();
    let mut found = children(&root).unwrap();
    found.sort_unstable_by_key(|pid| pid.as_raw());
    assert_eq!(
        found,
        [Pid::from_raw(11), Pid::from_raw(13), Pid::from_raw(15)]
    );
}

#[test]
fn persistent_malformed_status_refuses_without_retaining_proc_contents() {
    for stat in [
        &b"11 (private-proc-fixture) S \xff"[..],
        &b"\xff (private-proc-fixture) S 41"[..],
        &b"11 (private-proc-fixture) \xff 41"[..],
        b"private-proc-fixture",
        b"11 (private-proc-fixture) S nope",
        b"11 (private-proc-fixture) S -1",
        b"11 (private-proc-fixture) SS 41",
        b"11 (private-proc-fixture) S",
        b"12 (private-proc-fixture) S 41",
    ] {
        let root = fixture();
        status(&root, 11, stat);
        let error = children(&root).unwrap_err();
        assert_eq!(error, ContainmentError::InvalidStat);
        assert!(!error.to_string().contains("private-proc-fixture"));
        assert!(!format!("{error:?}").contains("private-proc-fixture"));
    }
}

#[test]
fn unavailable_roots_and_unreadable_status_are_not_empty_proofs() {
    let root = fixture();
    let missing = root.join("missing");
    assert_eq!(
        children(&missing),
        Err(ContainmentError::Proc(io::ErrorKind::NotFound))
    );
    let entry = root.join("11");
    fs::create_dir(&entry).unwrap();
    fs::create_dir(entry.join("stat")).unwrap();
    assert_eq!(
        children(&root),
        Err(ContainmentError::Proc(io::ErrorKind::IsADirectory))
    );
}

#[test]
fn discovery_checks_the_original_deadline_during_traversal() {
    let root = fixture();
    for pid in 10..20 {
        status(&root, pid, format!("{pid} (name) S 41 0 0"));
    }
    let base = Instant::now();
    let count = Cell::new(0_u32);
    let result = proc::children(&root, Pid::from_raw(41), base + BUDGET, || {
        let current = count.get();
        count.set(current + 1);
        base + Duration::from_millis(u64::from(current) * 500)
    });
    assert_eq!(result, Err(ContainmentError::TimedOut));
    assert!(count.get() < 10);
    let calls = Cell::new(0);
    let reads = Cell::new(0);
    let clock = || {
        let call = calls.get();
        calls.set(call + 1);
        if call == 0 { base } else { base + BUDGET }
    };
    let result = proc::read_children(&root, Pid::from_raw(41), base + BUDGET, clock, |path| {
        reads.set(reads.get() + 1);
        fs::read(path)
    });
    assert_eq!(result, Err(ContainmentError::TimedOut));
    assert_eq!(reads.get(), 0);
    let empty = fixture();
    calls.set(0);
    assert_eq!(
        proc::children(&empty, Pid::from_raw(41), base + BUDGET, clock),
        Err(ContainmentError::TimedOut)
    );
    assert_eq!(
        proc::children(&root.join("missing"), Pid::from_raw(41), base, || base),
        Err(ContainmentError::TimedOut)
    );
}

#[test]
fn disappearing_stat_errors_differ_from_persistent_read_failures() {
    for (errno, expected) in [
        (libc::ENOENT, Ok(vec![Pid::from_raw(12)])),
        (libc::ESRCH, Ok(vec![Pid::from_raw(12)])),
        (
            libc::EACCES,
            Err(ContainmentError::Proc(io::ErrorKind::PermissionDenied)),
        ),
    ] {
        let root = fixture();
        status(&root, 11, "11 (gone) S 41 0 0");
        status(&root, 12, "12 (present) S 41 0 0");
        let found = proc::read_children(
            &root,
            Pid::from_raw(41),
            Instant::now() + BUDGET,
            Instant::now,
            |path| {
                if path.parent().unwrap().file_name() == Some(std::ffi::OsStr::new("11")) {
                    Err(io::Error::from_raw_os_error(errno))
                } else {
                    fs::read(path)
                }
            },
        );
        assert_eq!(found, expected);
    }
}
