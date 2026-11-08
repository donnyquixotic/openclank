use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> TestResult<Option<Fixture>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "association frame requires the native private profile"
        );
    }
    if let Some(fixture) = &fixture {
        fixture.seed()?;
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn census(selected: &mut StoredAssociation<'_>) -> Result<usize, AssociationError> {
    let queries = Cell::new(0);
    selected.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| queries.set(queries.get() + 1),
    ))?;
    Ok(queries.get())
}

#[test]
fn stored_association_frame_checks_each_original_alias_once_per_side_and_reads_once() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    for worktree in [&fixture.worktree, &fixture.lock.data().worktree] {
        let mut selected = StoredAssociation::open(&fixture.lock, worktree)
            .unwrap()
            .unwrap();
        let nodes = if Arc::ptr_eq(worktree, &fixture.worktree) {
            6
        } else {
            5
        };
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            assert_eq!(
                census(&mut selected).unwrap(),
                2 * native_queries() * nodes + 39
            );
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                2 * u64::try_from(native_opens() * nodes).unwrap()
            );
            assert_eq!(count.entries, 4);
            assert_eq!(selected.binding, fixture.binding);
        }
    }
}

#[test]
fn stored_association_frame_cancels_every_actual_query_and_preempts_without_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
        .unwrap()
        .unwrap();
    assert_eq!(census(&mut selected).unwrap(), 12 * native_queries() + 39);
    for stop in 1..=12 * native_queries() + 39 {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = selected.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            },
        ));
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    let result = selected.recheck_controlled(VerificationControl::bounded(deadline(), &cancel));
    assert_eq!(
        verification_failure(&result.unwrap_err()),
        Some(VerificationError::Cancelled)
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn stored_association_frame_closes_every_owner_after_reading_and_before_byte_mismatch() {
    for change in [
        "worktree-alias",
        "data-alias",
        "repository-alias",
        "lock-mode",
        "lock-name",
        "lock-links",
        "namespace",
        "object",
        "unrelated",
    ] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .unwrap();
        fixture.invalidate("bytes").unwrap();
        let queries = Cell::new(0);
        let result = selected.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 6 * native_queries() + 21 {
                    match change {
                        "repository-alias" => {
                            fs::remove_file(fixture.scratch.join(change)).unwrap();
                        }
                        "unrelated" => {
                            fs::write(fixture.scratch.join(change), b"unrelated").unwrap();
                        }
                        _ => fixture.invalidate(change).unwrap(),
                    }
                }
            },
        ));
        let error = result.unwrap_err();
        match change {
            "worktree-alias" => assert!(matches!(error, AssociationError::Identity(_))),
            "object" => assert!(matches!(
                error,
                AssociationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Changed))
            )),
            "unrelated" => {
                assert!(matches!(
                    error,
                    AssociationError::Snapshot(ProtectedSnapshotError::Changed)
                ));
                assert_eq!(queries.get(), 12 * native_queries() + 39);
            }
            _ => assert!(
                matches!(error, AssociationError::Lock(_)),
                "{change}: {error:?}"
            ),
        }
    }
}

#[test]
fn stored_association_frame_preserves_original_complete_bytes_and_native_first_cause() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
        .unwrap()
        .unwrap();
    for change in ["first", "last", "shorter"] {
        let mut bytes = serde_json::to_vec(&fixture.binding).unwrap();
        match change {
            "first" => bytes[0] = b'[',
            "last" => *bytes.last_mut().unwrap() = b']',
            _ => {
                bytes.pop();
            }
        }
        fs::write(fixture.path(), bytes).unwrap();
        assert!(matches!(
            selected.recheck(),
            Err(AssociationError::Snapshot(ProtectedSnapshotError::Changed))
        ));
        assert_eq!(selected.binding, fixture.binding);
    }
    fs::remove_file(fixture.scratch.join("worktree-alias")).unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let result = selected.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &|| {
            queries.set(queries.get() + 1);
            if queries.get() == 4 * native_queries() + 9 {
                cancel.cancel();
            }
        },
    ));
    assert!(
        matches!(result, Err(AssociationError::Identity(IdentityError::Io(error))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 4 * native_queries() + 9);
    assert!(cancel.is_cancelled());
}

#[test]
fn stored_association_frame_rejects_a_fresh_private_parent_before_any_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let bindings = PrivateDirectory::open(
        fixture.lock.data(),
        OsStr::new("bindings"),
        InvocationUser::capture(),
    )
    .unwrap();
    let worktrees = bindings.open_child(OsStr::new("worktrees")).unwrap();
    let snapshot =
        ProtectedBindingSnapshot::open(&worktrees, OsStr::new(&fixture.filename())).unwrap();
    let mut selected = StoredAssociation {
        lock: &fixture.lock,
        worktree: Arc::clone(&fixture.worktree),
        snapshot,
        binding: fixture.binding.clone(),
    };
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        selected.recheck(),
        Err(AssociationError::Snapshot(ProtectedSnapshotError::File(
            PrivateFileError::Changed
        )))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn stored_association_frame_keeps_the_original_deadline_during_read_and_final_closing() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
        .unwrap()
        .unwrap();
    for stop in [6 * native_queries() + 20, 12 * native_queries() + 39] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let result = selected.recheck_controlled(VerificationControl::with_query_hook(
            end,
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            },
        ));
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn stored_association_frame_reads_complete_original_bytes_through_eof_and_keeps_its_bound() {
    use crate::filesystem::identity::outside::binding_file::BindingFileError;
    use oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES;
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let mut bytes = serde_json::to_vec(&fixture.binding).unwrap();
    bytes.resize(16391, b' ');
    fs::write(fixture.path(), &bytes).unwrap();
    let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
        .unwrap()
        .unwrap();
    assert_eq!(census(&mut selected).unwrap(), 12 * native_queries() + 41);
    *bytes.last_mut().unwrap() = b'\n';
    fs::write(fixture.path(), &bytes).unwrap();
    assert!(matches!(
        selected.recheck(),
        Err(AssociationError::Snapshot(ProtectedSnapshotError::Changed))
    ));
    fs::write(fixture.path(), vec![b' '; MAX_REPOSITORY_BINDING_BYTES + 1]).unwrap();
    assert!(matches!(
        selected.recheck(),
        Err(AssociationError::Snapshot(ProtectedSnapshotError::Read(
            BindingFileError::TooLarge
        )))
    ));
    assert_eq!(selected.binding, fixture.binding);
}

#[test]
fn stored_association_frame_requires_its_original_lock_and_preempts_before_owner_validation() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let Some(other) = self::fixture().unwrap() else {
        return;
    };
    let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
        .unwrap()
        .unwrap();
    let mut inputs = selected.verification();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        other
            .lock
            .verify_association(&mut inputs, VerificationControl::unbounded()),
        Err(AssociationError::Lock(BindingLockError::WrongRoots))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    let error = other
        .lock
        .verify_association(
            &mut inputs,
            VerificationControl::bounded(deadline(), &cancel),
        )
        .unwrap_err();
    assert_eq!(
        verification_failure(&error),
        Some(VerificationError::Cancelled)
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

const fn private_failure(error: &PrivateError) -> Option<VerificationError> {
    match error {
        PrivateError::Outside(super::super::super::OutsideError::Identity(
            IdentityError::Verification(error),
        ))
        | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(error))) => {
            Some(*error)
        }
        _ => None,
    }
}

const fn file_failure(error: &PrivateFileError) -> Option<VerificationError> {
    match error {
        PrivateFileError::Identity(IdentityError::Verification(error)) => Some(*error),
        PrivateFileError::Private(error) => private_failure(error),
        _ => None,
    }
}

pub(super) const fn verification_failure(error: &AssociationError) -> Option<VerificationError> {
    match error {
        AssociationError::Identity(IdentityError::Verification(error)) => Some(*error),
        AssociationError::Lock(BindingLockError::Directory(error)) => private_failure(error),
        AssociationError::Lock(BindingLockError::File(error))
        | AssociationError::Snapshot(ProtectedSnapshotError::File(error)) => file_failure(error),
        _ => None,
    }
}
