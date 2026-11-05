use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::private_file::PrivateFileError;

#[test]
fn binding_scope_repeats_all_participating_association_and_lock_syncs_after_native_failure() {
    for failure in [1, 2, 3] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let branch = fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &branch).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let calls = Cell::new(0);
        let lock_path = fixture.scratch.join("data/bindings/lock");
        let result = scope.sync_with(
            |association| {
                calls.set(calls.get() + 1);
                if failure == calls.get() {
                    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o644)).unwrap();
                    Err(AssociationError::Snapshot(ProtectedSnapshotError::File(
                        PrivateFileError::Io(io::Error::from_raw_os_error(5)),
                    )))
                } else {
                    association.sync_durable()
                }
            },
            |lock| {
                calls.set(calls.get() + 1);
                if failure == calls.get() {
                    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o644)).unwrap();
                    Err(BindingLockError::Io(io::Error::from_raw_os_error(5)))
                } else {
                    lock.sync_durable()
                }
            },
        );
        assert_eq!(calls.get(), failure);
        if failure < 3 {
            assert!(
                matches!(result,Err(ScopeError::Association(AssociationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Io(error))))) if error.raw_os_error()==Some(5))
            );
        } else {
            assert!(
                matches!(result,Err(ScopeError::Lock(BindingLockError::Io(error))) if error.raw_os_error()==Some(5))
            );
        }
        drop(scope);
        fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600)).unwrap();
        let mut retry =
            BindingScope::select(&lock, fixture.discover("branch/deep").unwrap()).unwrap();
        for _ in 0..2 {
            let synced = RefCell::new(Vec::new());
            retry
                .sync_with(
                    |association| {
                        synced
                            .borrow_mut()
                            .push(association.binding()?.worktree().to_owned());
                        association.sync_durable()
                    },
                    |lock| {
                        synced.borrow_mut().push("lock".to_owned());
                        lock.sync_durable()
                    },
                )
                .unwrap();
            assert_eq!(
                *synced.borrow(),
                [branch.worktree(), fixture.main.to_str().unwrap(), "lock"]
            );
        }
    }
}

#[test]
fn binding_scope_rechecks_after_each_association_sync_and_after_final_lock_sync() {
    for point in [1, 2, 3] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let branch = fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &branch).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let calls = Cell::new(0);
        let appear = || {
            store(
                &lock,
                &change(
                    &branch,
                    "worktree",
                    fixture.main.join("branch/deep").to_str().unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        };
        let result = scope.sync_with(
            |_| {
                calls.set(calls.get() + 1);
                if point == calls.get() {
                    appear();
                }
                Ok(())
            },
            |_| {
                calls.set(calls.get() + 1);
                appear();
                Ok(())
            },
        );
        assert_eq!(calls.get(), point);
        assert!(matches!(result, Err(ScopeError::AssociationAppeared)));
    }
}
