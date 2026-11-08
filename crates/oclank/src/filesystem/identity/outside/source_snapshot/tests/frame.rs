use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::{IdentityError, VerificationError};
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
    let Observation::Present { file, bytes } = &snapshot.0 else {
        return Err(SourceSnapshotError::Changed);
    };
    file.parent().verify_source_bytes(file, bytes, control)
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
fn source_byte_owner_shares_original_graph_around_complete_reads_at_each_fresh_call() {
    for length in [0, 1, 8193, MAX_SOURCE_BYTES] {
        let fixture = Scratch::created("source-byte-count");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        let expected = vec![0xff; length];
        payload(&parent, &expected).unwrap();
        let mut snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        for _ in 0..2 {
            let counter = OpenCountScope::start().unwrap();
            snapshot.recheck().unwrap();
            let count = counter.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(8 * native_opens()).unwrap()
            );
            assert_eq!(count.entries, 2);
        }
        let Observation::Present { file, bytes } = &snapshot.0 else {
            panic!("present fixture")
        };
        let counter = OpenCountScope::start().unwrap();
        assert_eq!(read_checked(file, read_body).unwrap(), *bytes);
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            u64::try_from(16 * native_opens()).unwrap()
        );
        assert_eq!(
            file.file().stream_position().unwrap(),
            u64::try_from(length).unwrap()
        );
        assert_eq!(snapshot.bytes(), Some(expected.as_slice()));
    }
}

#[test]
fn source_byte_owner_compares_all_bytes_and_length_despite_equal_modified_time() {
    for change in ["first", "last", "shorter", "too-large"] {
        let fixture = Scratch::created("source-byte-exact");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        let original = vec![b'x'; 16391];
        payload(&parent, &original).unwrap();
        let mut snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        let path = parent.outside().canonical_path().join("source");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut replacement = original.clone();
        match change {
            "first" => replacement[0] = b'y',
            "last" => *replacement.last_mut().unwrap() = b'y',
            "shorter" => {
                replacement.pop();
            }
            "too-large" => replacement.resize(MAX_SOURCE_BYTES + 1, b'x'),
            _ => unreachable!(),
        }
        fs::write(&path, replacement).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        let error = snapshot.recheck().unwrap_err();
        if change == "too-large" {
            assert!(matches!(error, SourceSnapshotError::TooLarge));
        } else {
            assert!(
                matches!(error, SourceSnapshotError::Changed),
                "{change}: {error:?}"
            );
        }
        assert_eq!(snapshot.bytes(), Some(original.as_slice()));
    }
}

#[test]
fn source_byte_owner_applies_actual_controls_to_rewind_each_read_and_closing_queries() {
    let fixture = Scratch::created("source-byte-controls");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    payload(&parent, &vec![0xff; 8193]).unwrap();
    let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
    assert_eq!(census(&snapshot).unwrap(), 8 * native_queries() + 22);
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
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn source_byte_owner_keeps_original_parent_name_profiles_and_roots_through_closing() {
    for change in [
        "parent",
        "mode",
        "links",
        "name",
        "repository-alias",
        "data-alias",
    ] {
        let fixture = Scratch::created("source-byte-closing");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        payload(&parent, b"original").unwrap();
        let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        let queries = Cell::new(0);
        let result = controlled(
            &snapshot,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 4 * native_queries() + 12 {
                    invalidate(&fixture, &parent, change).unwrap();
                }
            }),
        );
        assert!(result.is_err(), "{change}");
        assert!(controlled(&snapshot, VerificationControl::unbounded()).is_err());
    }
    let fixture = Scratch::created("source-byte-parent");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    payload(&parent, b"original").unwrap();
    let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
    let Observation::Present { file, bytes } = &snapshot.0 else {
        panic!("present fixture")
    };
    let data = OutsideDirectory::open_existing(
        &fixture.join("data-alias"),
        &parent.outside().repository,
        &parent.outside().worktree,
    )
    .unwrap();
    let equivalent =
        PrivateDirectory::open(&data, OsStr::new("rules"), InvocationUser::capture()).unwrap();
    let counter = OpenCountScope::start().unwrap();
    assert!(matches!(
        equivalent.verify_source_bytes(file, bytes, VerificationControl::unbounded()),
        Err(SourceSnapshotError::File(PrivateFileError::Changed))
    ));
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn source_byte_mismatch_waits_for_named_file_and_private_closing_errors() {
    for change in ["mode", "parent"] {
        let fixture = Scratch::created("source-byte-precedence");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        payload(&parent, b"original").unwrap();
        let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        fs::write(
            parent.outside().canonical_path().join("source"),
            b"changed!",
        )
        .unwrap();
        let queries = Cell::new(0);
        let result = controlled(
            &snapshot,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 4 * native_queries() + 12 {
                    invalidate(&fixture, &parent, change).unwrap();
                }
            }),
        );
        assert!(
            matches!(
                result,
                Err(SourceSnapshotError::File(PrivateFileError::Private(
                    PrivateError::Protection(ProtectionError::InsecureAccess),
                )))
            ),
            "{change}"
        );
    }
}

#[test]
fn source_byte_owner_preserves_deadlines_at_actual_body_and_final_queries() {
    let fixture = Scratch::created("source-byte-deadline");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    payload(&parent, b"original").unwrap();
    let snapshot = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
    for stop in [
        4 * native_queries() + 10,
        4 * native_queries() + 11,
        census(&snapshot).unwrap(),
    ] {
        let queries = Cell::new(0);
        let end = Instant::now() + Duration::from_secs(1);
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
        SourceSnapshotError::File(
            PrivateFileError::Identity(IdentityError::Verification(error))
            | PrivateFileError::Private(
                PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(error)))
                | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(
                    error,
                ))),
            ),
        ) => Some(*error),
        _ => None,
    }
}
