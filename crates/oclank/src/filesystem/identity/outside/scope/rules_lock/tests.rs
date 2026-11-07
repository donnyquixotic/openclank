use std::cell::Cell;
use std::fs;
use std::io::Seek;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};

fn path(fixture: &Fixture, binding: &oclank_core::permissions::RepositoryBinding) -> PathBuf {
    fixture
        .scratch
        .join("data/rules")
        .join(format!("{}.lock", binding.repository_key().as_str()))
}

#[test]
fn repository_rules_lock_shares_full_main_key_and_never_reads_truncates_or_unlinks_its_body() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let expected = fixture.linked().unwrap();
    let discovery = fixture.discover("branch/deep").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut selected = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    assert_eq!(selected.access().unwrap(), RulesAccess::Exclusive);
    assert_eq!(
        selected.namespace().unwrap().outside().canonical_path(),
        fixture.scratch.join("data/rules")
    );
    assert_eq!(
        fs::metadata(fixture.scratch.join("data/rules"))
            .unwrap()
            .mode()
            & 0o7777,
        0o700
    );
    assert_eq!(
        fs::metadata(path(&fixture, &expected)).unwrap().mode() & 0o7777,
        0o600
    );
    drop(selected);
    let bytes = b"never interpreted or rewritten\0\xff\n";
    fs::write(path(&fixture, &expected), bytes).unwrap();
    fs::set_permissions(path(&fixture, &expected), fs::Permissions::from_mode(0o400)).unwrap();
    let original = fs::metadata(path(&fixture, &expected)).unwrap().ino();
    let mut selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    assert_eq!(selected.file.file().stream_position().unwrap(), 0);
    selected.sync_durable().unwrap();
    selected.sync_durable().unwrap();
    assert_eq!(selected.file.file().stream_position().unwrap(), 0);
    drop(selected);
    assert_eq!(fs::read(path(&fixture, &expected)).unwrap(), bytes);
    assert_eq!(
        fs::metadata(path(&fixture, &expected)).unwrap().ino(),
        original
    );
    drop(scope);
    drop(lock);
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let selected = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    assert_eq!(selected.file.file().metadata().unwrap().ino(), original);
    drop(selected);
    assert_eq!(
        fs::read_dir(fixture.scratch.join("data/rules"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn repository_rules_lock_public_shared_and_exclusive_operations_contend_on_one_original_file() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut first = BindingScope::select(&lock, discovery).unwrap();
    let mut second = BindingScope::select(&lock, fixture.discover(".").unwrap()).unwrap();
    let mut writer = BindingScope::select(&lock, fixture.discover(".").unwrap()).unwrap();
    let one = first.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let two = second.acquire_rules_lock(RulesAccess::Shared).unwrap();
    assert!(matches!(
        writer.acquire_rules_lock(RulesAccess::Exclusive),
        Err(RulesLockError::LockBusy)
    ));
    drop(one);
    drop(two);
    let held = writer.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    assert!(matches!(
        first.acquire_rules_lock(RulesAccess::Shared),
        Err(RulesLockError::LockBusy)
    ));
    assert!(matches!(
        second.acquire_rules_lock(RulesAccess::Exclusive),
        Err(RulesLockError::LockBusy)
    ));
    drop(held);
    first.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
}

#[test]
fn repository_rules_lock_rejects_unprotected_namespaces_and_files_before_native_acquisition() {
    for changed in [
        "namespace-mode",
        "file-mode",
        "links",
        "symlink",
        "directory",
        "scope",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        let file = path(&fixture, &binding);
        match changed {
            "namespace-mode" => {
                fs::set_permissions(
                    fixture.scratch.join("data/rules"),
                    fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            "file-mode" => {
                fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            }
            "links" => {
                fs::hard_link(&file, fixture.scratch.join("alias")).unwrap();
            }
            "symlink" | "directory" => {
                fs::rename(&file, file.with_extension("original")).unwrap();
                if changed == "symlink" {
                    symlink(file.with_extension("original"), &file).unwrap();
                } else {
                    fs::create_dir(&file).unwrap();
                }
            }
            _ => {
                fs::rename(fixture.main.join(".git"), fixture.main.join("old-git")).unwrap();
            }
        }
        let called = Cell::new(false);
        let result = scope.acquire_rules_with(RulesAccess::Shared, |_, _| {
            called.set(true);
            Err(TryLockError::Error(io::Error::other(
                "unexpected native lock",
            )))
        });
        assert!(result.is_err(), "{changed}");
        assert!(!called.get(), "{changed}");
    }
}

#[test]
fn repository_rules_lock_rechecks_after_native_acquisition_and_preserves_native_errors() {
    for changed in ["mode", "links", "name", "namespace", "scope", "association"] {
        for native_error in [false, true] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let file = path(&fixture, &binding);
            let result = scope.acquire_rules_with(RulesAccess::Exclusive, |selected, access| {
                assert_eq!(access, RulesAccess::Exclusive);
                selected.try_lock()?;
                match changed {
                    "mode" => {
                        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
                    }
                    "links" => {
                        fs::hard_link(&file, fixture.scratch.join("alias")).unwrap();
                    }
                    "name" => {
                        fs::rename(&file, file.with_extension("original")).unwrap();
                        fs::copy(file.with_extension("original"), &file).unwrap();
                    }
                    "namespace" => {
                        fs::set_permissions(
                            fixture.scratch.join("data/rules"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap();
                    }
                    "association" => {
                        store(&lock, &binding).unwrap();
                    }
                    _ => {
                        fs::rename(fixture.main.join(".git"), fixture.main.join("old-git"))
                            .unwrap();
                    }
                }
                if native_error {
                    Err(TryLockError::Error(io::Error::from_raw_os_error(13)))
                } else {
                    Ok(())
                }
            });
            if native_error {
                assert!(
                    matches!(result, Err(RulesLockError::Io(error)) if error.raw_os_error() == Some(13))
                );
            } else {
                assert!(result.is_err(), "{changed}");
            }
        }
    }
}

#[test]
fn repository_rules_lock_checks_original_proofs_at_each_use_without_reopening_a_candidate() {
    for changed in [
        "mode",
        "links",
        "name",
        "namespace-mode",
        "namespace-object",
        "scope",
        "association",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let file = path(&fixture, &binding);
        match changed {
            "mode" => {
                fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            }
            "links" => {
                fs::hard_link(&file, fixture.scratch.join("alias")).unwrap();
            }
            "name" => {
                fs::rename(&file, file.with_extension("original")).unwrap();
                fs::copy(file.with_extension("original"), &file).unwrap();
            }
            "namespace-mode" => {
                fs::set_permissions(
                    fixture.scratch.join("data/rules"),
                    fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            "namespace-object" => {
                fs::rename(
                    fixture.scratch.join("data/rules"),
                    fixture.scratch.join("old-rules"),
                )
                .unwrap();
                fs::create_dir(fixture.scratch.join("data/rules")).unwrap();
                fs::set_permissions(
                    fixture.scratch.join("data/rules"),
                    fs::Permissions::from_mode(0o700),
                )
                .unwrap();
            }
            "association" => {
                store(&lock, &binding).unwrap();
            }
            _ => {
                fs::rename(fixture.main.join(".git"), fixture.main.join("old-git")).unwrap();
            }
        }
        assert!(selected.recheck().is_err(), "{changed}");
        assert!(selected.namespace().is_err(), "{changed}");
        assert!(selected.access().is_err(), "{changed}");
        let called = Cell::new(false);
        assert!(
            selected
                .sync_with(
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                    |_| {
                        called.set(true);
                        Ok(())
                    }
                )
                .is_err()
        );
        assert!(!called.get(), "{changed}");
    }
}

mod durability;

mod frame;
