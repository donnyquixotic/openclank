use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::OutsideError;
use oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn namespace(fixture: &Scratch) -> Result<Option<Arc<PrivateDirectory>>, ProtectedSnapshotError> {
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
    snapshot: &ProtectedBindingSnapshot,
    control: VerificationControl<'_>,
) -> Result<(), ProtectedSnapshotError> {
    snapshot
        .file
        .parent()
        .verify_association_bytes(&snapshot.file, &snapshot.bytes, control)
}

fn census(snapshot: &ProtectedBindingSnapshot) -> Result<usize, ProtectedSnapshotError> {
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
fn association_byte_owner_shares_each_original_chain_and_keeps_its_own_bound() {
    for depth in [1, 2] {
        for length in [0, 8193, MAX_REPOSITORY_BINDING_BYTES] {
            let fixture = Scratch::created("association-byte-count");
            let Some(mut parent) = namespace(&fixture).unwrap() else {
                return;
            };
            if depth == 2 {
                parent = parent
                    .create_private_child(OsStr::new("worktrees"))
                    .unwrap();
            }
            let bytes = vec![0xff; length];
            payload(&parent, OsStr::new("binding"), &bytes).unwrap();
            let mut snapshot =
                ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
            for _ in 0..2 {
                let counter = OpenCountScope::start().unwrap();
                snapshot.recheck().unwrap();
                let count = counter.finish_counts().unwrap();
                assert_eq!(
                    count.directories,
                    2 * u64::try_from(native_opens()).unwrap() * (depth + 3)
                );
                assert_eq!(count.entries, 2);
            }
            let counter = OpenCountScope::start().unwrap();
            assert_eq!(read_checked(&snapshot.file, read_body).unwrap(), bytes);
            assert_eq!(
                counter.finish_counts().unwrap().directories,
                4 * u64::try_from(native_opens()).unwrap() * (depth + 3)
            );
            assert_eq!(
                snapshot.file.file().stream_position().unwrap(),
                u64::try_from(length).unwrap()
            );
            assert_eq!(snapshot.bytes(), bytes);
            fs::write(
                parent.outside().canonical_path().join("binding"),
                vec![0xff; MAX_REPOSITORY_BINDING_BYTES + 1],
            )
            .unwrap();
            assert!(matches!(
                snapshot.recheck(),
                Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
            ));
            assert_eq!(
                snapshot.file.file().stream_position().unwrap(),
                u64::try_from(MAX_REPOSITORY_BINDING_BYTES + 1).unwrap()
            );
        }
    }
}

#[test]
fn association_byte_owner_controls_every_query_and_original_body_deadlines() {
    let fixture = Scratch::created("association-byte-controls");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    payload(&parent, OsStr::new("binding"), &vec![0xff; 8193]).unwrap();
    let snapshot = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
    assert_eq!(census(&snapshot).unwrap(), 8 * native_queries() + 22);
    for stop in 1..=census(&snapshot).unwrap() {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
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
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
    for stop in [
        4 * native_queries() + 10,
        4 * native_queries() + 11,
        census(&snapshot).unwrap(),
    ] {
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

#[test]
fn association_byte_owner_keeps_exact_private_parent_and_complete_bytes() {
    let fixture = Scratch::created("association-byte-originals");
    let Some(parent) = namespace(&fixture).unwrap() else {
        return;
    };
    let original = vec![b'x'; 16391];
    payload(&parent, OsStr::new("binding"), &original).unwrap();
    let mut snapshot = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
    let data = OutsideDirectory::open_existing(
        &fixture.join("data-alias"),
        &parent.outside().repository,
        &parent.outside().worktree,
    )
    .unwrap();
    let equivalent =
        PrivateDirectory::open(&data, OsStr::new("bindings"), InvocationUser::capture()).unwrap();
    let counter = OpenCountScope::start().unwrap();
    assert!(matches!(
        equivalent.verify_association_bytes(
            &snapshot.file,
            snapshot.bytes(),
            VerificationControl::unbounded()
        ),
        Err(ProtectedSnapshotError::File(PrivateFileError::Changed))
    ));
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
    for change in ["first", "last", "shorter"] {
        let mut replacement = original.clone();
        match change {
            "first" => replacement[0] = b'y',
            "last" => *replacement.last_mut().unwrap() = b'y',
            "shorter" => {
                replacement.pop();
            }
            _ => unreachable!(),
        }
        fs::write(
            parent.outside().canonical_path().join("binding"),
            replacement,
        )
        .unwrap();
        assert!(
            matches!(snapshot.recheck(), Err(ProtectedSnapshotError::Changed)),
            "{change}"
        );
        assert_eq!(snapshot.bytes(), original);
    }
}

#[test]
fn association_byte_mismatch_waits_for_file_private_and_native_closing_errors() {
    for change in [
        "mode",
        "parent",
        "repository-alias",
        "data-alias",
        "links",
        "name",
    ] {
        let fixture = Scratch::created("association-byte-closing");
        let Some(parent) = namespace(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"original").unwrap();
        let snapshot = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
        fs::write(
            parent.outside().canonical_path().join("binding"),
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
            matches!(result, Err(ProtectedSnapshotError::File(_))),
            "{change}"
        );
    }
}

const fn verification_failure(error: &ProtectedSnapshotError) -> Option<VerificationError> {
    match error {
        ProtectedSnapshotError::File(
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
