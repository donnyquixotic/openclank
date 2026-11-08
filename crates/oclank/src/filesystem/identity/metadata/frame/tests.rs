use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io::{self, Seek};
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn root(scratch: &Scratch, depth: usize) -> Result<Arc<DirectoryIdentity>, MetadataError> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("alias"))?;
    let mut root = DirectoryIdentity::open(&scratch.join("alias"))?;
    for _ in 0..depth {
        fs::create_dir(std::path::Path::new(root.recorded_path()).join("d"))?;
        root = root.open_child(OsStr::new("d"))?;
    }
    Ok(root)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn census(file: &MetadataFile) -> Result<usize, MetadataError> {
    let queries = Cell::new(0);
    file.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| {
            queries.set(queries.get() + 1);
        },
    ))?;
    Ok(queries.get())
}

#[test]
fn metadata_frame_counts_every_original_parent_and_never_reads_or_seeks_opaque_bodies() {
    for depth in [0, 4, 12] {
        let scratch = Scratch::created("metadata-frame-count");
        let root = root(&scratch, depth).unwrap();
        let mut n = 0;
        let mut next = Some(root.native.as_ref());
        while let Some(node) = next {
            n += 1;
            next = node.original_anchor();
        }
        assert_eq!(n, depth + 1);
        for name in ["HEAD", "config", ".git", "commondir", "gitdir"] {
            let path = std::path::Path::new(root.recorded_path()).join(name);
            fs::write(&path, vec![0xff; 16_384]).unwrap();
            let mut file = MetadataFile::open_named(&root, name).unwrap();
            file.file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            let mut borrowed = &file.file;
            borrowed.seek(io::SeekFrom::Start(7)).unwrap();
            for _ in 0..2 {
                let count = OpenCountScope::start().unwrap();
                assert_eq!(census(&file).unwrap(), 2 * fixture_local_queries() * n + 4);
                let counts = count.finish_counts().unwrap();
                assert_eq!(
                    counts.directories,
                    u64::try_from(2 * fixture_local_opens() * n).unwrap()
                );
                assert_eq!(counts.entries, 1);
                assert_eq!(borrowed.stream_position().unwrap(), 7);
                let count = OpenCountScope::start().unwrap();
                file.recheck().unwrap();
                let counts = count.finish_counts().unwrap();
                assert_eq!(
                    counts.directories,
                    u64::try_from(2 * fixture_local_opens() * n).unwrap()
                );
                assert_eq!(counts.entries, 1);
                assert_eq!(borrowed.stream_position().unwrap(), 7);
            }
            fs::write(path, b"body changes do not change marker identity").unwrap();
            file.recheck().unwrap();
        }
    }
}

#[test]
fn metadata_frame_controls_every_native_query_and_preempted_checks_do_no_io() {
    let scratch = Scratch::created("metadata-frame-controls");
    let root = root(&scratch, 2).unwrap();
    fs::write(
        std::path::Path::new(root.recorded_path()).join("HEAD"),
        b"opaque",
    )
    .unwrap();
    let file = MetadataFile::open_named(&root, "HEAD").unwrap();
    let total = census(&file).unwrap();
    assert_eq!(total, 2 * fixture_local_queries() * 3 + 4);
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = file
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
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
        assert_eq!(seen.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(
        file.recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn metadata_frame_closes_original_alias_and_refuses_stale_owner_before_named_file_io() {
    for before in [false, true] {
        let scratch = Scratch::created("metadata-frame-parent");
        let root = root(&scratch, 1).unwrap();
        fs::write(
            std::path::Path::new(root.recorded_path()).join("config"),
            b"opaque",
        )
        .unwrap();
        let file = MetadataFile::open_named(&root, "config").unwrap();
        let mutate = || {
            fs::remove_file(scratch.join("alias")).unwrap();
            fs::create_dir(scratch.join("alias")).unwrap();
        };
        if before {
            mutate();
        }
        let queries = Cell::new(0);
        let fired = Cell::new(false);
        let count = OpenCountScope::start().unwrap();
        let error = file
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if !before && queries.get() == 2 * fixture_local_queries() + 4 {
                        mutate();
                        fired.set(true);
                    }
                },
            ))
            .unwrap_err();
        let counts = count.finish_counts().unwrap();
        assert!(matches!(error, MetadataError::Identity(_)));
        assert_eq!(fired.get(), !before);
        assert_eq!(counts.entries, u64::from(!before));
    }
}

#[test]
fn metadata_frame_rejects_foreign_equal_parent_frame_and_unsafe_names_before_file_io() {
    let scratch = Scratch::created("metadata-frame-foreign");
    let root = root(&scratch, 0).unwrap();
    fs::write(
        std::path::Path::new(root.recorded_path()).join("HEAD"),
        b"opaque",
    )
    .unwrap();
    let file = MetadataFile::open_named(&root, "HEAD").unwrap();
    let equivalent = DirectoryIdentity::open(std::path::Path::new(root.recorded_path())).unwrap();
    graph::verify(&equivalent.native, |checked| -> Result<(), MetadataError> {
        let count = OpenCountScope::start().unwrap();
        let error = file.recheck_within(&checked).unwrap_err();
        assert!(matches!(
            error,
            MetadataError::Identity(IdentityError::Verification(
                VerificationError::MissingDependency
            ))
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        Ok(())
    })
    .unwrap();
    for name in ["", ".", "..", "../HEAD", "/HEAD", "HEAD/child"] {
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            open_regular_controlled(
                root.directory(),
                OsStr::new(name),
                VerificationControl::unbounded()
            ),
            Err(NamedFileError::Identity(IdentityError::InvalidName))
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        open_regular_controlled(root.directory(), OsStr::new("HEAD\0"), VerificationControl::unbounded()),
        Err(NamedFileError::OpenIo(error)) if error.kind() == io::ErrorKind::InvalidInput
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn metadata_frame_preserves_named_native_errors_before_late_cancel_and_original_inode() {
    for kind in ["missing", "directory", "link", "replacement"] {
        let scratch = Scratch::created("metadata-frame-errors");
        let root = root(&scratch, 0).unwrap();
        let path = std::path::Path::new(root.recorded_path()).join("HEAD");
        fs::write(&path, b"same bytes").unwrap();
        let file = MetadataFile::open_named(&root, "HEAD").unwrap();
        fs::rename(&path, path.with_file_name("old")).unwrap();
        match kind {
            "directory" => fs::create_dir(&path).unwrap(),
            "link" => symlink("old", &path).unwrap(),
            "replacement" => fs::write(&path, b"same bytes").unwrap(),
            _ => (),
        }
        let error = file.recheck().unwrap_err();
        match kind {
            "replacement" => assert!(matches!(error, MetadataError::Changed)),
            "directory" => assert!(
                matches!(error, MetadataError::Io(error) if error.kind()==io::ErrorKind::InvalidInput)
            ),
            "missing" => {
                assert!(
                    matches!(error, MetadataError::Io(error) if error.kind()==io::ErrorKind::NotFound)
                );
                let cancel = CancellationToken::new();
                let queries = Cell::new(0);
                let error = file
                    .recheck_controlled(VerificationControl::with_query_hook(
                        deadline(),
                        &cancel,
                        &|| {
                            queries.set(queries.get() + 1);
                            if queries.get() == fixture_local_queries() + 1 {
                                cancel.cancel();
                            }
                        },
                    ))
                    .unwrap_err();
                assert_eq!(queries.get(), fixture_local_queries() + 1);
                assert!(
                    matches!(error, MetadataError::Io(error) if error.kind()==io::ErrorKind::NotFound)
                );
            }
            _ => assert!(
                matches!(error, MetadataError::Io(error) if error.raw_os_error()==Some(libc::ELOOP))
            ),
        }
    }
}

#[test]
fn metadata_frame_keeps_original_deadline_at_named_open_and_final_parent_closing() {
    for stop in [fixture_local_queries() + 1, 2 * fixture_local_queries() + 4] {
        let scratch = Scratch::created("metadata-frame-deadline");
        let root = root(&scratch, 0).unwrap();
        fs::write(
            std::path::Path::new(root.recorded_path()).join("HEAD"),
            b"opaque",
        )
        .unwrap();
        let file = MetadataFile::open_named(&root, "HEAD").unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = file
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            MetadataError::Identity(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(seen.get(), stop);
    }
}
