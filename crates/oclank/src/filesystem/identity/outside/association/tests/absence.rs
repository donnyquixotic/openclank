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
    let selected = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            selected.is_some(),
            "association absence requires the native private profile"
        );
    }
    Ok(selected)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

const fn reason(error: &AssociationAbsenceError) -> Option<VerificationError> {
    match error {
        AssociationAbsenceError::Invalid(error) => frame::verification_failure(error),
        AssociationAbsenceError::Appeared => None,
    }
}

#[test]
fn association_absence_frame_retains_the_full_key_and_checks_each_original_node_on_both_sides() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    assert!(
        StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .is_none()
    );
    let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
    fs::write(
        fixture
            .path()
            .with_file_name(format!("{}.json", &fixture.filename()[..16])),
        b"unrelated",
    )
    .unwrap();
    for _ in 0..2 {
        let queries = Cell::new(0);
        let count = OpenCountScope::start().unwrap();
        absent
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| queries.set(queries.get() + 1),
            ))
            .unwrap();
        let count = count.finish_counts().unwrap();
        assert_eq!(
            (count.directories, count.entries),
            (u64::try_from(12 * native_opens()).unwrap(), 2)
        );
        assert_eq!(queries.get(), 12 * native_queries() + 23);
    }
    fixture.seed().unwrap();
    assert!(matches!(
        absent.recheck(),
        Err(AssociationAbsenceError::Appeared)
    ));
}

#[test]
fn association_absence_frame_controls_every_query_and_preempts_without_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
    for stop in 1..=12 * native_queries() + 23 {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = absent.recheck_controlled(VerificationControl::with_query_hook(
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
            reason(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        reason(
            &absent
                .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
                .unwrap_err()
        ),
        Some(VerificationError::Cancelled)
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn association_absence_frame_closes_all_original_owners_after_the_missing_query() {
    for change in [
        "worktree-alias",
        "data-alias",
        "repository-alias",
        "lock-mode",
        "lock-name",
        "namespace",
        "unrelated",
    ] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
        let queries = Cell::new(0);
        let result = absent.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 6 * native_queries() + 12 {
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
        match change {
            "worktree-alias" => assert!(matches!(
                result,
                Err(AssociationAbsenceError::Invalid(
                    AssociationError::Identity(_)
                ))
            )),
            "unrelated" => {
                result.unwrap();
                assert_eq!(queries.get(), 12 * native_queries() + 23);
            }
            _ => assert!(
                matches!(
                    result,
                    Err(AssociationAbsenceError::Invalid(AssociationError::Lock(_)))
                ),
                "{change}: {result:?}"
            ),
        }
    }
}

#[test]
fn association_absence_frame_refuses_every_new_entry_without_reading_or_adopting_it() {
    for kind in ["regular", "directory", "symlink", "fifo"] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
        match kind {
            "regular" => fs::write(fixture.path(), vec![0xff; 131_073]).unwrap(),
            "directory" => fs::create_dir(fixture.path()).unwrap(),
            "symlink" => symlink("missing", fixture.path()).unwrap(),
            _ => rustix::fs::mknodat(
                rustix::fs::CWD,
                fixture.path(),
                rustix::fs::FileType::Fifo,
                rustix::fs::Mode::RUSR,
                0,
            )
            .unwrap(),
        }
        let queries = Cell::new(0);
        let error = absent
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| queries.set(queries.get() + 1),
            ))
            .unwrap_err();
        assert!(matches!(error, AssociationAbsenceError::Appeared), "{kind}");
        assert_eq!(queries.get(), 6 * native_queries() + 12);
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let error = absent
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == 6 * native_queries() + 12 {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert_eq!(reason(&error), Some(VerificationError::Cancelled));
        assert_eq!(queries.get(), 6 * native_queries() + 12);
    }
}

#[test]
fn association_absence_frame_keeps_native_alias_failure_and_exact_lock_ownership() {
    let Some(original) = fixture().unwrap() else {
        return;
    };
    let Some(other) = fixture().unwrap() else {
        return;
    };
    let absent = AssociationAbsence::from_missing(&original.lock, &original.worktree);
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        other
            .lock
            .verify_association_absence(&absent, VerificationControl::unbounded()),
        Err(AssociationAbsenceError::Invalid(AssociationError::Lock(
            BindingLockError::WrongRoots
        )))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    fs::remove_file(original.scratch.join("worktree-alias")).unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let error = absent
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 4 * native_queries() + 9 {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    assert!(
        matches!(error, AssociationAbsenceError::Invalid(AssociationError::Identity(IdentityError::Io(error))) if error.kind()==io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 4 * native_queries() + 9);
    assert!(cancel.is_cancelled());
}

#[test]
fn association_absence_frame_keeps_actual_lookup_error_before_late_cancellation() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
    let parent = fixture.lock.worktrees().outside();
    fs::set_permissions(parent.canonical_path(), fs::Permissions::from_mode(0o0)).unwrap();
    let probe = rustix::fs::statat(
        &parent.native.directory().0,
        fixture.filename(),
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    );
    fs::set_permissions(parent.canonical_path(), fs::Permissions::from_mode(0o700)).unwrap();
    let denied = matches!(probe, Err(rustix::io::Errno::ACCESS));
    assert!(denied || matches!(probe, Err(rustix::io::Errno::NOENT)));
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let error = absent
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 6 * native_queries() + 11 {
                    fs::set_permissions(parent.canonical_path(), fs::Permissions::from_mode(0o0))
                        .unwrap();
                }
                if queries.get() == 6 * native_queries() + 12 {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    fs::set_permissions(parent.canonical_path(), fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        assert!(
            matches!(error, AssociationAbsenceError::Invalid(AssociationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Io(error)))) if error.kind()==io::ErrorKind::PermissionDenied)
        );
    } else {
        assert_eq!(reason(&error), Some(VerificationError::Cancelled));
    }
    assert_eq!(queries.get(), 6 * native_queries() + 12);
}

#[test]
fn association_absence_frame_preserves_the_original_lookup_and_closing_deadlines() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let absent = AssociationAbsence::from_missing(&fixture.lock, &fixture.worktree);
    for stop in [6 * native_queries() + 12, 12 * native_queries() + 23] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let result = absent.recheck_controlled(VerificationControl::with_query_hook(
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
            reason(&result.unwrap_err()),
            Some(VerificationError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
}
