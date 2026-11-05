use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;

#[test]
fn repository_rules_lock_repeats_complete_scope_file_and_ancestor_durability_and_preserves_errors()
{
    for failed in 0..=3 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut selected = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        let calls = Cell::new(0);
        let result = selected.sync_with(
            |scope| {
                calls.set(calls.get() + 1);
                if failed == 1 {
                    Err(ScopeError::Lock(BindingLockError::Io(
                        io::Error::from_raw_os_error(13),
                    )))
                } else {
                    scope.sync_durable()
                }
            },
            |file| {
                calls.set(calls.get() + 1);
                if failed == 2 {
                    fs::set_permissions(
                        path(&fixture, &binding),
                        fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                    Err(PrivateFileError::Io(io::Error::from_raw_os_error(13)))
                } else {
                    file.sync_all()
                }
            },
            |directory| {
                calls.set(calls.get() + 1);
                if failed == 3 {
                    fs::set_permissions(
                        path(&fixture, &binding),
                        fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                    Err(PrivateError::Outside(OutsideError::Identity(
                        IdentityError::Io(io::Error::from_raw_os_error(13)),
                    )))
                } else {
                    directory.sync_ancestors()
                }
            },
        );
        if failed == 0 {
            result.unwrap();
            assert_eq!(calls.get(), 3);
            selected.sync_durable().unwrap();
        } else {
            match (failed, result.unwrap_err()) {
                (1, RulesLockError::Scope(ScopeError::Lock(BindingLockError::Io(error))))
                | (2, RulesLockError::File(PrivateFileError::Io(error)))
                | (
                    3,
                    RulesLockError::Directory(PrivateError::Outside(OutsideError::Identity(
                        IdentityError::Io(error),
                    ))),
                ) => assert_eq!(error.raw_os_error(), Some(13)),
                other => panic!("unexpected failure: {other:?}"),
            }
            assert_eq!(calls.get(), failed);
        }
    }
}

#[test]
fn repository_rules_lock_rechecks_between_successful_sync_steps_and_after_ancestor_sync() {
    for changed in 1..=3 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let calls = Cell::new(0);
        let mutate = |at| {
            if changed == at {
                fs::set_permissions(
                    fixture.scratch.join("data/bindings/lock"),
                    fs::Permissions::from_mode(0o644),
                )
                .unwrap();
            }
        };
        let result = selected.sync_with(
            |scope| {
                calls.set(calls.get() + 1);
                scope.sync_durable()?;
                mutate(1);
                Ok(())
            },
            |file| {
                calls.set(calls.get() + 1);
                file.sync_all()?;
                mutate(2);
                Ok(())
            },
            |directory| {
                calls.set(calls.get() + 1);
                directory.sync_ancestors()?;
                mutate(3);
                Ok(())
            },
        );
        assert!(result.is_err(), "{changed}");
        assert_eq!(calls.get(), changed);
    }
}
