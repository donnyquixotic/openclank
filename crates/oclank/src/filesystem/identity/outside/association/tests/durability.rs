use std::cell::RefCell;

use super::*;

#[test]
fn stored_association_repeats_complete_snapshot_and_lock_sync_on_reuse_and_retry() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    fixture.seed().unwrap();
    for failure in ["snapshot", "lock", "none"] {
        let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .unwrap();
        let order = RefCell::new(Vec::new());
        let result = selected.sync_with(
            |snapshot| {
                order.borrow_mut().push("snapshot");
                if failure == "snapshot" {
                    fixture.invalidate("lock-mode").unwrap();
                    Err(ProtectedSnapshotError::File(PrivateFileError::Io(
                        io::Error::from_raw_os_error(5),
                    )))
                } else {
                    snapshot.sync_durable()
                }
            },
            |lock| {
                order.borrow_mut().push("lock");
                if failure == "lock" {
                    fixture.invalidate("lock-mode").unwrap();
                    Err(BindingLockError::Io(io::Error::from_raw_os_error(5)))
                } else {
                    lock.sync_durable()
                }
            },
        );
        match failure {
            "snapshot" => {
                assert!(
                    matches!(result, Err(AssociationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Io(error)))) if error.raw_os_error() == Some(5))
                );
                assert_eq!(*order.borrow(), ["snapshot"]);
            }
            "lock" => {
                assert!(
                    matches!(result, Err(AssociationError::Lock(BindingLockError::Io(error))) if error.raw_os_error() == Some(5))
                );
                assert_eq!(*order.borrow(), ["snapshot", "lock"]);
            }
            _ => {
                result.unwrap();
                assert_eq!(*order.borrow(), ["snapshot", "lock"]);
            }
        }
        fs::set_permissions(
            fixture.scratch.join("data/bindings/lock"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        drop(selected);
        let mut retry = StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .unwrap();
        for _ in 0..2 {
            order.borrow_mut().clear();
            retry
                .sync_with(
                    |snapshot| {
                        order.borrow_mut().push("snapshot");
                        snapshot.sync_durable()
                    },
                    |lock| {
                        order.borrow_mut().push("lock");
                        lock.sync_durable()
                    },
                )
                .unwrap();
            assert_eq!(*order.borrow(), ["snapshot", "lock"]);
        }
    }
}

#[test]
fn stored_association_guards_both_sync_boundaries_before_any_dependent_publication() {
    for point in ["snapshot", "lock"] {
        for change in [
            "bytes",
            "object",
            "lock-mode",
            "lock-name",
            "namespace",
            "worktree-alias",
        ] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            fixture.seed().unwrap();
            let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
                .unwrap()
                .unwrap();
            let calls = Cell::new(0);
            let result = selected.sync_with(
                |_| {
                    calls.set(1);
                    if point == "snapshot" {
                        fixture.invalidate(change).unwrap();
                    }
                    Ok(())
                },
                |_| {
                    calls.set(2);
                    fixture.invalidate(change).unwrap();
                    Ok(())
                },
            );
            assert!(result.is_err(), "{point} {change}");
            assert_eq!(calls.get(), if point == "snapshot" { 1 } else { 2 });
        }
    }
}
