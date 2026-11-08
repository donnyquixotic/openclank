use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
fn local_queries() -> u64 {
    u64::try_from(fixture_local_queries()).unwrap()
}
fn local_opens() -> u64 {
    u64::try_from(fixture_local_opens()).unwrap()
}
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::procfs::{Procfs, descriptor_name::DescriptorNameError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn entry_owner_frame_counts_fresh_complete_checks_and_retained_selection_graphs() {
    for depth in [0, 4, 8, 16, 32] {
        let scratch = Scratch::created("entry-owner-count");
        let mut parent = NativeDirectory::open(&scratch).unwrap();
        for _ in 0..depth {
            fs::create_dir(parent.canonical_path().join("d")).unwrap();
            parent = parent.open_child(OsStr::new("d")).unwrap();
        }
        fs::write(parent.canonical_path().join("file"), b"unread fixture").unwrap();
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let entry = parent
            .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
            .unwrap();
        let nodes = depth + 1;
        let edges = depth;
        let kernel_subjects = 4;
        let bound = 8 * (nodes + edges + kernel_subjects) + 32;
        let mut previous = None;
        for _ in 0..2 {
            let queries = Cell::new(0_u64);
            let hook = || queries.set(queries.get() + 1);
            let count = OpenCountScope::start().unwrap();
            recheck(
                &entry,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
            let opens = count.finish().unwrap();
            let public_count = OpenCountScope::start().unwrap();
            entry.recheck(deadline(), &cancel).unwrap();
            assert_eq!(public_count.finish().unwrap(), opens);
            assert!(opens <= bound);
            if depth == 0 {
                assert_eq!(
                    (queries.get(), opens),
                    ((2 * local_queries() + 115), 2 * local_opens() + 12)
                );
            }
            if let Some(previous) = previous {
                assert_eq!((queries.get(), opens), previous);
            }
            previous = Some((queries.get(), opens));
        }
    }
}

#[test]
fn entry_owner_frame_checks_every_actual_query_with_original_cancellation() {
    let scratch = Scratch::created("entry-owner-cancel");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let entry = parent
        .select_entry(
            OsStr::new("file"),
            &kernel,
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap();
    for stop in 1..=(2 * local_queries() + 115) {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        assert_eq!(
            recheck(
                &entry,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(EntryError::Cancelled)
        );
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn entry_owner_frame_keeps_final_held_metadata_after_native_parent_closing() {
    let scratch = Scratch::created("entry-owner-final-file");
    fs::write(scratch.join("file"), b"original").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let entry = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (2 * local_queries() + 59) {
            fs::write(scratch.join("file"), b"changed original contents").unwrap();
        }
    };
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        recheck(
            &entry,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(EntryError::Changed)
    );
    assert_eq!(queries.get(), (2 * local_queries() + 60));
    assert_eq!(count.finish().unwrap(), 2 * local_opens() + 6);
}

#[test]
fn entry_owner_frame_closes_original_parent_alias_and_requeries_after_return() {
    let scratch = Scratch::created("entry-owner-alias");
    fs::create_dir(scratch.join("target")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    fs::write(scratch.join("target/file"), b"unread fixture").unwrap();
    symlink("target", scratch.join("alias")).unwrap();
    let parent = NativeDirectory::open(&scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let entry = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (local_queries() + 32) {
            fs::remove_file(scratch.join("alias")).unwrap();
            symlink("other", scratch.join("alias")).unwrap();
        }
    };
    assert_eq!(
        recheck(
            &entry,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(EntryError::Changed)
    );
    assert!(queries.get() > (local_queries() + 32));
    assert_eq!(entry.recheck(deadline(), &cancel), Err(EntryError::Changed));
    fs::remove_file(scratch.join("alias")).unwrap();
    symlink("target", scratch.join("alias")).unwrap();
    fs::write(
        scratch.join("target/unrelated"),
        b"permitted generic directory change",
    )
    .unwrap();
    entry.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn entry_owner_frame_requires_exact_native_and_procfs_original_scopes() {
    let scratch = Scratch::created("entry-owner-membership");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let other = NativeDirectory::open(&scratch).unwrap();
    assert!(!Arc::ptr_eq(&parent, &other));
    let kernel = Procfs::open().unwrap();
    let entry = parent
        .select_entry(
            OsStr::new("file"),
            &kernel,
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        graph::verify_roots_controlled(
            [other.as_ref()],
            VerificationControl::unbounded(),
            |checked| kernel.recheck_entry_within(&entry, &checked)
        ),
        Err(EntryError::Parent)
    );
    assert_eq!(count.finish().unwrap(), local_opens());
    let other_kernel = Procfs::open().unwrap();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        graph::verify_roots_controlled(
            [parent.as_ref()],
            VerificationControl::unbounded(),
            |checked| other_kernel.recheck_entry_within(&entry, &checked)
        ),
        Err(EntryError::Kernel(DescriptorNameError::Changed))
    );
    assert_eq!(count.finish().unwrap(), local_opens() + 3);
}

#[test]
fn entry_owner_frame_checks_original_deadline_at_first_and_final_queries() {
    let scratch = Scratch::created("entry-owner-expiry");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let entry = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    for stop in [1, (2 * local_queries() + 115)] {
        let deadline = Instant::now() + Duration::from_millis(100);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert_eq!(
            recheck(
                &entry,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(EntryError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn entry_owner_frame_keeps_real_missing_lookup_before_simultaneous_cancellation() {
    let scratch = Scratch::created("entry-owner-native-error");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let entry = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        match queries.get() {
            q if q == local_queries() + 29 => {
                fs::rename(scratch.join("file"), scratch.join("retained")).unwrap();
            }
            q if q == local_queries() + 30 => cancel.cancel(),
            _ => {}
        }
    };
    assert_eq!(
        recheck(
            &entry,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(EntryError::Changed)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), (local_queries() + 30));
}

#[test]
fn entry_fixed_metadata_leaf_checks_original_stamp_and_name_before_outer_final_guard() {
    let scratch = Scratch::created("entry-local-originals");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for change in 0..4 {
        let mut entry = parent
            .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
            .unwrap();
        match change {
            0 => entry.metadata.st_size ^= 1,
            1 => entry.metadata.st_uid ^= 1,
            2 => entry.metadata.st_ctime_nsec ^= 1,
            3 => entry.path = scratch.join("other"),
            _ => unreachable!(),
        }
        assert_eq!(
            graph::verify_roots_controlled(
                [parent.as_ref()],
                VerificationControl::bounded(deadline(), &cancel),
                |checked| kernel.recheck_entry_within(&entry, &checked)
            ),
            Err(EntryError::Changed)
        );
    }
}
