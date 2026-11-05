use std::cell::RefCell;

use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::outside::OutsideError;

#[test]
fn binding_lock_repeats_file_and_both_complete_namespace_syncs_for_created_and_reused_files() {
    let fixture = Fixture::new().unwrap();
    if !fixture.supported().unwrap() {
        return;
    }
    for _ in 0..2 {
        let held = fixture.acquire().unwrap();
        for _ in 0..2 {
            let order = RefCell::new(Vec::new());
            held.sync_with(
                |file| {
                    order.borrow_mut().push("file");
                    file.sync_all()
                },
                |parent| {
                    let name = parent.outside().canonical_path().file_name().unwrap();
                    order.borrow_mut().push(if name == "bindings" {
                        "bindings"
                    } else {
                        assert_eq!(name, "worktrees");
                        "worktrees"
                    });
                    parent.sync_ancestors()
                },
            )
            .unwrap();
            assert_eq!(*order.borrow(), ["file", "bindings", "worktrees"]);
        }
    }
}

#[test]
fn binding_lock_stops_on_sync_failures_and_retries_the_entire_sequence() {
    for failure in ["file", "bindings", "worktrees"] {
        let fixture = Fixture::new().unwrap();
        if !fixture.supported().unwrap() {
            return;
        }
        let held = fixture.acquire().unwrap();
        let calls = Cell::new(0);
        let result = held.sync_with(
            |_| {
                calls.set(calls.get() + 1);
                if failure == "file" {
                    fixture.invalidate("mode").unwrap();
                    Err(PrivateFileError::Io(io::Error::from_raw_os_error(5)))
                } else {
                    Ok(())
                }
            },
            |parent| {
                calls.set(calls.get() + 1);
                if parent.outside().canonical_path().file_name().unwrap() == failure {
                    fixture.invalidate("mode").unwrap();
                    Err(PrivateError::Outside(OutsideError::Identity(
                        IdentityError::Io(io::Error::from_raw_os_error(5)),
                    )))
                } else {
                    Ok(())
                }
            },
        );
        match result {
            Err(BindingLockError::File(PrivateFileError::Io(error))) if failure == "file" => {
                assert_eq!(error.raw_os_error(), Some(5));
                assert_eq!(calls.get(), 1);
            }
            Err(BindingLockError::Directory(PrivateError::Outside(OutsideError::Identity(
                IdentityError::Io(error),
            )))) => {
                assert_eq!(error.raw_os_error(), Some(5));
                assert_eq!(calls.get(), if failure == "bindings" { 2 } else { 3 });
            }
            _ => panic!("native sync failure lost"),
        }
        fs::set_permissions(fixture.lock_path(), fs::Permissions::from_mode(0o600)).unwrap();
        calls.set(0);
        held.sync_with(
            |_| {
                calls.set(calls.get() + 1);
                Ok(())
            },
            |_| {
                calls.set(calls.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls.get(), 3);
    }
}

#[test]
fn binding_lock_guards_every_sync_boundary_including_the_final_worktrees_sync() {
    for point in [1, 2, 3] {
        for change in [
            "name",
            "mode",
            "links",
            "bindings",
            "worktrees",
            "data-alias",
        ] {
            let fixture = Fixture::new().unwrap();
            if !fixture.supported().unwrap() {
                return;
            }
            let held = fixture.acquire().unwrap();
            let calls = Cell::new(0);
            let result = held.sync_with(
                |_| {
                    calls.set(1);
                    if point == 1 {
                        fixture.invalidate(change)?;
                    }
                    Ok(())
                },
                |_| {
                    calls.set(calls.get() + 1);
                    if point == calls.get() {
                        fixture
                            .invalidate(change)
                            .map_err(IdentityError::from)
                            .map_err(OutsideError::from)?;
                    }
                    Ok(())
                },
            );
            assert!(result.is_err(), "{point} {change}");
            assert_eq!(calls.get(), point);
        }
    }
}
