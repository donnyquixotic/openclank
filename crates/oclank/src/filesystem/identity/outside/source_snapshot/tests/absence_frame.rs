use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::{IdentityError, VerificationError};
use std::ffi::OsString;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn namespace(fixture: &Scratch) -> TestResult<Option<Arc<PrivateDirectory>>> {
    let selected = parent(fixture)?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(selected.is_some());
    }
    Ok(selected)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn controlled(
    snapshot: &SourceSnapshot,
    control: VerificationControl<'_>,
) -> Result<(), SourceSnapshotError> {
    let Observation::Absent { parent, name } = &snapshot.0 else {
        return Err(SourceSnapshotError::Changed);
    };
    parent.verify_source_absence(name, control)
}

fn census(snapshot: &SourceSnapshot) -> Result<usize, SourceSnapshotError> {
    let queries = Cell::new(0);
    controlled(
        snapshot,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            queries.set(queries.get() + 1);
        }),
    )?;
    Ok(queries.get())
}

#[test]
fn source_absence_owner_reuses_original_graph_at_each_fresh_recheck() {
    let fixture = Scratch::created("source-absence-frame-count");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    let name = OsStr::from_bytes(b"missing-\xff");
    let mut snapshot = SourceSnapshot::open(&parent, name).unwrap();
    for _ in 0..2 {
        let counter = OpenCountScope::start().unwrap();
        assert_eq!(census(&snapshot).unwrap(), 8 * native_queries() + 5);
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            u64::try_from(8 * native_opens()).unwrap()
        );
        let counter = OpenCountScope::start().unwrap();
        snapshot.recheck().unwrap();
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            u64::try_from(8 * native_opens()).unwrap()
        );
    }
    let counter = OpenCountScope::start().unwrap();
    check_absent(&parent, || {
        parent
            .outside()
            .native
            .directory()
            .0
            .symlink_metadata(name)
            .map(|_| ())
    })
    .unwrap();
    assert_eq!(
        counter.finish_counts().unwrap().directories,
        u64::try_from(16 * native_opens()).unwrap()
    );
    assert_eq!(snapshot.bytes(), None);
    assert!(!parent.outside().canonical_path().join(name).exists());
}

#[test]
fn source_absence_owner_checks_every_query_including_successful_missing() {
    let fixture = Scratch::created("source-absence-frame-control");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    let snapshot = SourceSnapshot::open(&parent, OsStr::new("missing")).unwrap();
    for stop in 1..=census(&snapshot).unwrap() {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let result = controlled(
            &snapshot,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            }),
        );
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let counter = OpenCountScope::start().unwrap();
    assert!(controlled(&snapshot, VerificationControl::bounded(deadline(), &cancel)).is_err());
    assert!(
        controlled(
            &snapshot,
            VerificationControl::bounded(Instant::now(), &CancellationToken::new())
        )
        .is_err()
    );
    for name in ["", ".", "..", "a/b", "/absolute"] {
        assert!(
            parent
                .verify_source_absence(OsStr::new(name), VerificationControl::unbounded())
                .is_err()
        );
    }
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
    fs::write(parent.outside().canonical_path().join("missing"), b"new").unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let result = controlled(
        &snapshot,
        VerificationControl::with_query_hook(deadline(), &cancel, &|| {
            queries.set(queries.get() + 1);
            if queries.get() == 4 * native_queries() + 3 {
                cancel.cancel();
            }
        }),
    );
    assert_eq!(
        verification_failure(&result.unwrap_err()),
        Some(VerificationError::Cancelled)
    );
    assert_eq!(queries.get(), 4 * native_queries() + 3);
}

#[test]
fn source_absence_owner_refuses_new_entries_and_closes_each_original_context() {
    for kind in [
        "file",
        "directory",
        "symlink",
        "dangling",
        "parent",
        "repository-alias",
        "worktree-alias",
        "data-alias",
    ] {
        let fixture = Scratch::created("source-absence-frame-closing");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        let queries = Cell::new(0);
        let result = controlled(
            &snapshot,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                let before_lookup = matches!(kind, "file" | "directory" | "symlink" | "dangling");
                if queries.get()
                    == if before_lookup {
                        4 * native_queries() + 2
                    } else {
                        4 * native_queries() + 3
                    }
                {
                    let path = parent.outside().canonical_path().join("source");
                    match kind {
                        "file" => fs::write(path, b"new").unwrap(),
                        "directory" => fs::create_dir(path).unwrap(),
                        "symlink" => symlink(".", path).unwrap(),
                        "dangling" => symlink("nowhere", path).unwrap(),
                        _ => invalidate(&fixture, &parent, kind).unwrap(),
                    }
                }
            }),
        );
        if matches!(kind, "file" | "directory" | "symlink" | "dangling") {
            assert!(
                matches!(result, Err(SourceSnapshotError::Changed)),
                "{kind}"
            );
        } else {
            assert!(
                matches!(result, Err(SourceSnapshotError::Directory(_))),
                "{kind}"
            );
        }
        assert_eq!(snapshot.bytes(), None);
    }
}

#[test]
fn source_absence_owner_preserves_native_io_before_late_cancel() {
    let fixture = Scratch::created("source-absence-frame-native-error");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    let name = OsString::from("x".repeat(4096));
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let result = parent.verify_source_absence(
        &name,
        VerificationControl::with_query_hook(deadline(), &cancel, &|| {
            queries.set(queries.get() + 1);
            if queries.get() == 4 * native_queries() + 3 {
                cancel.cancel();
            }
        }),
    );
    assert!(matches!(result, Err(SourceSnapshotError::Io(_))));
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 4 * native_queries() + 3);
}

#[test]
fn source_absence_owner_keeps_original_deadline_after_missing_and_at_final_closing() {
    let fixture = Scratch::created("source-absence-frame-deadline");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    let snapshot = SourceSnapshot::open(&parent, OsStr::new("missing")).unwrap();
    for stop in [1, 4 * native_queries() + 3, census(&snapshot).unwrap()] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let result = controlled(
            &snapshot,
            VerificationControl::with_query_hook(end, &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            }),
        );
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
}

const fn verification_failure(error: &SourceSnapshotError) -> Option<VerificationError> {
    match error {
        SourceSnapshotError::Directory(
            PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(error)))
            | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(error))),
        ) => Some(*error),
        _ => None,
    }
}
