use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use oclank_core::tools::{
    LockFailure, Preparation, PreparedChange, Stop, Stopped, WriteBackend, WriteCall,
};
use tokio_util::sync::CancellationToken;

use super::super::super::RepositoryReads;
use super::super::super::tests::{repository, stop};
use super::super::tests::{
    another_session, changed_message, edit, not_read_message, policy, read, restrictions, write,
};
use super::*;

/// The change `call` prepares, which must apply.
fn prepared(reads: &RepositoryReads, call: &WriteCall) -> Box<dyn PreparedChange> {
    match WriteBackend::prepare(reads, call, &restrictions(policy()), &stop()).preparation {
        Preparation::Ready(change) => change,
        Preparation::Failed(failure) => panic!("{failure}"),
        Preparation::Denied(denial) => panic!("{denial:?}"),
    }
}

/// Prepares, locks, revalidates and installs `call`, as the session does.
fn applied(reads: &RepositoryReads, call: &WriteCall) -> Result<String, InstallFailure> {
    let mut change = prepared(reads, call);
    let _lock = reads.lock(&stop()).unwrap();
    change.revalidate(&stop()).unwrap();
    change.install(&stop())
}

fn install_failure(result: Result<String, InstallFailure>) -> InstallFailure {
    match result {
        Ok(text) => panic!("installed: {text}"),
        Err(failure) => failure,
    }
}

/// The engine's temporary names left in `directory`.
fn temporaries(directory: &Path) -> Vec<String> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(".oclank-write-"))
        .collect()
}

fn stale_install(path: &str) -> String {
    format!(
        "{path} changed before the edit could be installed; nothing was written. Read it again (edit class: stale)."
    )
}

#[test]
fn an_edit_is_installed_and_the_next_needs_no_read() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"one\ntwo\n")]) else {
        return;
    };
    let path = scratch.join("work/src/lib.rs");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    read(&reads, "src/lib.rs");
    assert_eq!(
        applied(&reads, &edit("src/lib.rs", "two", "2\n3")).unwrap(),
        "Applied edit to src/lib.rs: 1 line removed, 2 lines added."
    );
    assert_eq!(fs::read(&path).unwrap(), b"one\n2\n3\n");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o750,
        "an existing file keeps its permissions"
    );
    assert_eq!(
        applied(&reads, &write("src/lib.rs", "whole\n")).unwrap(),
        "Wrote src/lib.rs (6 bytes).",
        "a successful change advances the observation"
    );
    assert_eq!(fs::read(&path).unwrap(), b"whole\n");
    assert_eq!(temporaries(&scratch.join("work/src")), Vec::<String>::new());
}

#[test]
fn a_write_creates_its_missing_directories_and_names_them() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    assert_eq!(
        applied(&reads, &write("src/a/b/new.rs", "fn new() {}\n")).unwrap(),
        "Created src/a/b/new.rs (12 bytes). Created directories: src/a, src/a/b."
    );
    let work = scratch.join("work");
    assert_eq!(
        fs::read(work.join("src/a/b/new.rs")).unwrap(),
        b"fn new() {}\n"
    );
    assert!(work.join("src/a/b").is_dir());
    assert_eq!(
        applied(&reads, &edit("src/a/b/new.rs", "new", "old")).unwrap(),
        "Applied edit to src/a/b/new.rs: 1 line removed, 1 line added.",
        "a created file is observed"
    );
    assert_eq!(
        applied(&reads, &write("top.txt", "")).unwrap(),
        "Created top.txt (0 bytes)."
    );
}

#[test]
fn revalidation_finds_changes_since_preparation() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let mut change = prepared(&reads, &edit("a.txt", "before", "after"));
    fs::write(work.join("a.txt"), b"changed\n").unwrap();
    assert_eq!(
        change.revalidate(&stop()).unwrap_err().to_string(),
        changed_message("a.txt")
    );
    assert_eq!(
        prepared_failure(&reads, &edit("a.txt", "changed", "x")),
        not_read_message("a.txt"),
        "the change retired the observation"
    );
    let mut creation = prepared(&reads, &write("new/deeper/file.txt", "x"));
    fs::create_dir(work.join("new")).unwrap();
    assert_eq!(
        creation.revalidate(&stop()).unwrap_err().to_string(),
        changed_message("new/deeper/file.txt"),
        "a missing ancestor that appeared"
    );
    let mut creation = prepared(&reads, &write("b.txt", "x"));
    fs::write(work.join("b.txt"), b"racer").unwrap();
    assert!(creation.revalidate(&stop()).is_err());
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"changed\n");
}

fn prepared_failure(reads: &RepositoryReads, call: &WriteCall) -> String {
    match WriteBackend::prepare(reads, call, &restrictions(policy()), &stop()).preparation {
        Preparation::Failed(failure) => failure.to_string(),
        _ => panic!("expected a failure"),
    }
}

#[test]
fn a_change_between_revalidation_and_install_writes_nothing() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let mut change = prepared(&reads, &edit("a.txt", "before", "after"));
    change.revalidate(&stop()).unwrap();
    fs::write(work.join("a.txt"), b"racer\n").unwrap();
    let failure = install_failure(change.install(&stop()));
    assert!(matches!(failure, InstallFailure::Stale(_)));
    assert_eq!(failure.to_string(), stale_install("a.txt"));
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"racer\n");
    let mut creation = prepared(&reads, &write("b.txt", "mine"));
    creation.revalidate(&stop()).unwrap();
    fs::write(work.join("b.txt"), b"racer").unwrap();
    let failure = install_failure(creation.install(&stop()));
    assert_eq!(failure.to_string(), stale_install("b.txt"));
    assert_eq!(
        fs::read(work.join("b.txt")).unwrap(),
        b"racer",
        "the racer is kept"
    );
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn racing_entries_at_a_missing_directory() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let work = scratch.join("work");
    let mut change = prepared(&reads, &write("a/b/file.txt", "x"));
    change.revalidate(&stop()).unwrap();
    fs::create_dir(work.join("a")).unwrap();
    assert_eq!(
        change.install(&stop()).unwrap(),
        "Created a/b/file.txt (1 byte). Created directories: a/b.",
        "a directory a racer made is continued into, and not named"
    );
    let mut change = prepared(&reads, &write("c/d/file.txt", "x"));
    change.revalidate(&stop()).unwrap();
    fs::write(work.join("c"), b"racer").unwrap();
    let failure = install_failure(change.install(&stop()));
    assert!(matches!(failure, InstallFailure::Execution(_)));
    assert_eq!(
        failure.to_string(),
        "c appeared as something other than a directory; nothing was written."
    );
    assert_eq!(fs::read(work.join("c")).unwrap(), b"racer");
}

#[test]
fn a_stop_before_the_rename_installs_nothing() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let mut change = prepared(&reads, &write("new.txt", "x"));
    change.revalidate(&stop()).unwrap();
    let cancelled = stop();
    cancelled.cancel().cancel();
    let failure = install_failure(change.install(&cancelled));
    assert!(
        matches!(failure, InstallFailure::Stopped(Stopped::Cancelled, ref note) if note.is_empty()),
        "{failure:?}"
    );
    let work = scratch.join("work");
    assert!(!work.join("new.txt").exists());
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn two_sessions_do_not_interleave() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let other = another_session(&scratch, &reads);
    let held = reads.lock(&stop()).unwrap();
    let soon = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(100),
    );
    assert!(matches!(other.lock(&soon), Err(LockFailure::Busy)));
    let cancelled = stop();
    cancelled.cancel().cancel();
    assert!(matches!(
        other.lock(&cancelled),
        Err(LockFailure::Cancelled)
    ));
    drop(held);
    assert!(other.lock(&stop()).is_ok(), "released when dropped");
}

/// Stages `call`'s change in its parent, lets `race` act on the worktree
/// and the staged temporary's name, then swaps and finishes it, as install
/// does between its final check and its rename.
fn raced(
    reads: &RepositoryReads,
    call: &WriteCall,
    race: impl FnOnce(&str),
) -> Result<String, InstallFailure> {
    let prepared = reads
        .prepare_edit(call, &restrictions(policy()), &stop())
        .result
        .unwrap();
    let stop = stop();
    let parents = &prepared.names[..prepared.names.len() - 1];
    let parent = walk(reads, parents, stop.deadline(), stop.cancel())
        .unwrap()
        .unwrap();
    let temporary = prepared.stage(&parent, &[], &stop)?;
    race(&temporary.name().to_string_lossy());
    prepared.swap(&parent, &temporary, &[])?;
    prepared.finish(std::slice::from_ref(&parent), &[])
}

#[test]
fn a_competing_save_before_the_rename_is_kept() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("editor.tmp"), b"editor\n").unwrap();
        fs::rename(work.join("editor.tmp"), work.join("a.txt")).unwrap();
    }));
    assert!(matches!(failure, InstallFailure::Stale(_)), "{failure:?}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"editor\n");
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn an_object_substituted_at_the_temporary_name_is_never_installed() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let substitute = |name: &str| {
        fs::write(work.join("foreign"), b"foreign\n").unwrap();
        fs::rename(work.join("foreign"), work.join(name)).unwrap();
    };
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), substitute));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure
            .to_string()
            .starts_with("An entry appeared at the engine's temporary name")
    );
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"before\n");
    let left = temporaries(&work);
    assert_eq!(left.len(), 1, "the foreign entry is left where it appeared");
    assert_eq!(fs::read(work.join(&left[0])).unwrap(), b"foreign\n");
    fs::remove_file(work.join(&left[0])).unwrap();
    let failure = install_failure(raced(&reads, &write("new.txt", "mine"), substitute));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(!work.join("new.txt").exists(), "nothing is installed");
}

#[test]
fn an_in_place_save_before_the_rename_is_kept() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("a.txt"), b"in place\n").unwrap();
    }));
    assert!(matches!(failure, InstallFailure::Stale(_)), "{failure:?}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"in place\n");
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn cleanup_never_removes_an_entry_the_engine_did_not_write() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let work = scratch.join("work");
    let failure = install_failure(raced(&reads, &write("new.txt", "mine"), |name| {
        fs::write(work.join("foreign"), b"foreign\n").unwrap();
        fs::rename(work.join("foreign"), work.join(name)).unwrap();
        fs::write(work.join("new.txt"), b"racer").unwrap();
    }));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure
            .to_string()
            .contains("An entry the engine did not write is at"),
        "{failure}"
    );
    assert_eq!(fs::read(work.join("new.txt")).unwrap(), b"racer");
    let left = temporaries(&work);
    assert_eq!(left.len(), 1);
    assert_eq!(fs::read(work.join(&left[0])).unwrap(), b"foreign\n");
}

#[test]
fn a_parent_moved_out_of_the_worktree_receives_nothing() {
    let Some((scratch, reads)) = repository(&[("src/a.txt", b"before\n")]) else {
        return;
    };
    let (work, moved) = (scratch.join("work"), scratch.join("moved"));
    read(&reads, "src/a.txt");
    let away = || fs::rename(work.join("src"), &moved).unwrap();
    let back = || fs::rename(&moved, work.join("src")).unwrap();
    let failure = install_failure(raced(&reads, &edit("src/a.txt", "before", "after"), |_| {
        away();
    }));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure.to_string().contains("moved during the change"),
        "{failure}"
    );
    assert_eq!(fs::read(moved.join("a.txt")).unwrap(), b"before\n");
    assert_eq!(temporaries(&moved), Vec::<String>::new());
    back();
    let failure = install_failure(raced(&reads, &write("src/new.txt", "x"), |_| away()));
    assert!(
        failure.to_string().contains("moved during the change"),
        "{failure}"
    );
    assert!(!moved.join("new.txt").exists());
    assert_eq!(temporaries(&moved), Vec::<String>::new());
}

#[test]
fn a_replacement_keeps_the_group_of_the_file() {
    use std::os::unix::fs::MetadataExt;

    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let path = scratch.join("work/a.txt");
    let primary = rustix::process::getgid();
    let Some(other) = rustix::process::getgroups()
        .unwrap()
        .into_iter()
        .find(|group| *group != primary)
    else {
        // This account belongs to one group, so no other can be given.
        return;
    };
    rustix::fs::chown(&path, None, Some(other)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    read(&reads, "a.txt");
    applied(&reads, &edit("a.txt", "before", "after")).unwrap();
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.gid(), other.as_raw());
    assert_eq!(metadata.mode() & 0o7777, 0o640);
}

#[test]
fn a_substituted_ancestor_fails_revalidation() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    let work = scratch.join("work");
    let mut change = prepared(&reads, &write("src/new.txt", "x"));
    fs::rename(work.join("src"), work.join("old-src")).unwrap();
    fs::create_dir(work.join("src")).unwrap();
    assert_eq!(
        change.revalidate(&stop()).unwrap_err().to_string(),
        changed_message("src/new.txt")
    );
}

/// A default access list for a directory, in the kernel's extended
/// attribute layout, granting `user` read and write on new entries.
fn default_acl_granting(user: u32) -> Vec<u8> {
    const UNDEFINED: u32 = u32::MAX;
    let entries: [(u16, u16, u32); 5] = [
        (0x01, 0o7, UNDEFINED),
        (0x02, 0o6, user),
        (0x04, 0o4, UNDEFINED),
        (0x10, 0o7, UNDEFINED),
        (0x20, 0, UNDEFINED),
    ];
    let mut bytes = 2_u32.to_le_bytes().to_vec();
    for (tag, permissions, id) in entries {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(permissions.to_le_bytes());
        bytes.extend(id.to_le_bytes());
    }
    bytes
}

#[test]
fn a_replacement_inherits_no_access_list_from_its_directory() {
    let Some((scratch, reads)) = repository(&[("shared/a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::set_permissions(work.join("shared/a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    let granted = rustix::process::getuid().as_raw().wrapping_add(1);
    match rustix::fs::setxattr(
        work.join("shared"),
        "system.posix_acl_default",
        &default_acl_granting(granted),
        rustix::fs::XattrFlags::empty(),
    ) {
        Ok(()) => {}
        // This filesystem keeps no access lists, so none can be inherited.
        Err(rustix::io::Errno::NOTSUP) => return,
        Err(error) => panic!("{error}"),
    }
    read(&reads, "shared/a.txt");
    applied(&reads, &edit("shared/a.txt", "before", "after")).unwrap();
    let mut buffer = [0_u8; 256];
    assert_eq!(
        rustix::fs::getxattr(
            work.join("shared/a.txt"),
            "system.posix_acl_access",
            &mut buffer
        ),
        Err(rustix::io::Errno::NODATA),
        "the replacement grants nobody the original did not"
    );
    assert_eq!(
        fs::metadata(work.join("shared/a.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o640
    );
}
