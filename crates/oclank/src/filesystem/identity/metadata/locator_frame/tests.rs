use super::super::LocatorKind;
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::{self, FileTimes};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn root(scratch: &Scratch, depth: usize) -> Result<Arc<DirectoryIdentity>, MetadataError> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("alias"))?;
    let mut root = DirectoryIdentity::open(&scratch.join("alias"))?;
    for _ in 0..depth {
        fs::create_dir(Path::new(root.recorded_path()).join("d"))?;
        root = root.open_child(OsStr::new("d"))?;
    }
    Ok(root)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn census(file: &mut LocatorFile) -> Result<usize, MetadataError> {
    let queries = Cell::new(0);
    file.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| queries.set(queries.get() + 1),
    ))?;
    Ok(queries.get())
}

#[test]
fn locator_frame_counts_original_parent_union_and_exact_complete_input_for_all_three_slots() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("locator-frame-count");
        let root = root(&scratch, depth).unwrap();
        let mut n = 0;
        let mut next = Some(root.native.as_ref());
        while let Some(node) = next {
            n += 1;
            next = node.original_anchor();
        }
        assert_eq!(n, depth + 1);
        for kind in [
            LocatorKind::Worktree,
            LocatorKind::CommonDirectory,
            LocatorKind::Backlink,
        ] {
            let path = Path::new(root.recorded_path()).join(kind.name());
            for length in [0_usize, 1, 8192] {
                let bytes = vec![0xff; length];
                fs::write(&path, &bytes).unwrap();
                let mut locator = LocatorFile::open(&root, kind).unwrap();
                for _ in 0..2 {
                    let count = OpenCountScope::start().unwrap();
                    assert_eq!(
                        census(&mut locator).unwrap(),
                        2 * fixture_local_queries() * n + 10 + length.div_ceil(8192)
                    );
                    let count = count.finish_counts().unwrap();
                    assert_eq!(
                        count.directories,
                        u64::try_from(2 * fixture_local_opens() * n).unwrap()
                    );
                    assert_eq!(count.entries, 2);
                    let count = OpenCountScope::start().unwrap();
                    locator.recheck().unwrap();
                    let count = count.finish_counts().unwrap();
                    assert_eq!(
                        count.directories,
                        u64::try_from(2 * fixture_local_opens() * n).unwrap()
                    );
                    assert_eq!(count.entries, 2);
                    assert_eq!(locator.bytes(), bytes);
                }
            }
        }
    }
}

#[test]
fn locator_frame_compares_whole_original_bytes_and_length_without_refreshing_targets() {
    for change in ["first", "last", "shorter", "longer", "oversized"] {
        let scratch = Scratch::created("locator-frame-bytes");
        let root = root(&scratch, 0).unwrap();
        let path = Path::new(root.recorded_path()).join("commondir");
        let mut original = vec![b'a'; 4097];
        original[0] = b'.';
        fs::write(&path, &original).unwrap();
        let mut locator = LocatorFile::open(&root, LocatorKind::CommonDirectory).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut changed = original.clone();
        match change {
            "first" => changed[0] = b'b',
            "last" => changed[4096] = b'b',
            "shorter" => {
                changed.pop();
            }
            "longer" => changed.push(b'a'),
            _ => changed.resize(8193, b'a'),
        }
        fs::write(&path, changed).unwrap();
        fs::File::open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        let error = locator.recheck().unwrap_err();
        if change == "oversized" {
            assert!(matches!(error, MetadataError::TooLarge));
        } else {
            assert!(matches!(error, MetadataError::Changed));
        }
        assert_eq!(locator.bytes(), original);
        assert_eq!(
            locator.target().unwrap().as_os_str().as_encoded_bytes(),
            original
        );
    }
}

#[test]
fn locator_frame_controls_every_native_query_and_preempted_checks_do_no_io() {
    let scratch = Scratch::created("locator-frame-controls");
    let root = root(&scratch, 1).unwrap();
    fs::write(
        Path::new(root.recorded_path()).join(".git"),
        vec![b'a'; 8192],
    )
    .unwrap();
    let mut locator = LocatorFile::open(&root, LocatorKind::Worktree).unwrap();
    assert_eq!(
        census(&mut locator).unwrap(),
        (4 * fixture_local_queries() + 11)
    );
    for stop in 1..=(4 * fixture_local_queries() + 11) {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let error = locator
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert!(
            matches!(
                error,
                MetadataError::Identity(IdentityError::Verification(VerificationError::Cancelled))
            ),
            "query{stop}: {error}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(
        locator
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn locator_frame_closes_equal_reads_but_stops_on_original_byte_mismatch_before_later_io() {
    for change in ["name", "alias", "mismatch-and-alias"] {
        let scratch = Scratch::created("locator-frame-closing");
        let root = root(&scratch, 1).unwrap();
        let path = Path::new(root.recorded_path()).join("commondir");
        let original = vec![b'a'; 8192];
        fs::write(&path, &original).unwrap();
        let mut locator = LocatorFile::open(&root, LocatorKind::CommonDirectory).unwrap();
        if change == "mismatch-and-alias" {
            fs::write(&path, vec![b'b'; 8192]).unwrap();
        }
        let queries = Cell::new(0);
        let fired = Cell::new(false);
        let error = locator
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == (2 * fixture_local_queries() + 7) {
                        if change == "name" {
                            fs::rename(&path, path.with_file_name("old")).unwrap();
                            fs::write(&path, &original).unwrap();
                        } else {
                            fs::remove_file(scratch.join("alias")).unwrap();
                            fs::create_dir(scratch.join("alias")).unwrap();
                        }
                        fired.set(true);
                    }
                },
            ))
            .unwrap_err();
        assert!(fired.get());
        if change == "alias" {
            assert!(matches!(error, MetadataError::Identity(_)));
        } else {
            assert!(matches!(error, MetadataError::Changed));
        }
        if change == "mismatch-and-alias" {
            assert_eq!(queries.get(), (2 * fixture_local_queries() + 7));
        }
        assert_eq!(locator.bytes(), original);
    }
}

#[test]
fn locator_frame_preserves_native_read_failure_before_simultaneous_late_cancellation() {
    let scratch = Scratch::created("locator-frame-native-error");
    let root = root(&scratch, 1).unwrap();
    let path = Path::new(root.recorded_path()).join("gitdir");
    fs::write(&path, b"opaque").unwrap();
    let mut locator = LocatorFile::open(&root, LocatorKind::Backlink).unwrap();
    locator.metadata.file = fs::OpenOptions::new().write(true).open(path).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let error = locator
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == (2 * fixture_local_queries() + 6) {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    assert!(matches!(error, MetadataError::Io(error) if error.raw_os_error()==Some(libc::EBADF)));
    assert_eq!(queries.get(), (2 * fixture_local_queries() + 6));
    assert_eq!(locator.bytes(), b"opaque");
}

#[test]
fn locator_frame_keeps_original_deadline_at_actual_read_and_final_parent_closing() {
    for stop in [
        (2 * fixture_local_queries() + 6),
        (4 * fixture_local_queries() + 11),
    ] {
        let scratch = Scratch::created("locator-frame-deadline");
        let root = root(&scratch, 1).unwrap();
        fs::write(
            Path::new(root.recorded_path()).join("commondir"),
            vec![b'a'; 8192],
        )
        .unwrap();
        let mut locator = LocatorFile::open(&root, LocatorKind::CommonDirectory).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let error = locator
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            MetadataError::Identity(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn locator_frame_requires_original_namespace_name_and_decoding_role_independently() {
    let scratch = Scratch::created("locator-frame-role");
    let parent = root(&scratch, 0).unwrap();
    fs::write(
        Path::new(parent.recorded_path()).join(".git"),
        b"gitdir: ..",
    )
    .unwrap();
    let fresh = DirectoryIdentity::open(Path::new(parent.recorded_path())).unwrap();
    for change in ["parent", "name", "role"] {
        let mut locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
        match change {
            "parent" => locator.metadata.parent = Arc::clone(&fresh),
            "name" => locator.metadata.name = "commondir",
            _ => locator.kind = LocatorKind::CommonDirectory,
        }
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            locator.require_locator(&parent, LocatorKind::Worktree),
            Err(MetadataError::Changed)
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
}
