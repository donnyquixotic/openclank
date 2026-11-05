use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::*;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::scope::tests::{Fixture, path, store};

const PENDING: &str = ".pending-00000000000000000000000000000001";

#[test]
fn pending_association_preparation_retains_original_synced_bytes_and_unestablished_scope() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let expected = fixture.ordinary().unwrap();
    let discovery = fixture.discover("deep/inside").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let redactor = Redactor::new();
    let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
    let mut prepared = scope.prepare_association(&assertion, &redactor).unwrap();
    prepared
        .assertion
        .require_current(&mut prepared.scope, prepared.redactor)
        .unwrap();
    assert!(!prepared.scope.is_established().unwrap());
    assert!(!path(&lock, &expected).exists());
    assert_eq!(
        fs::read_dir(lock.worktrees().outside().canonical_path())
            .unwrap()
            .count(),
        1
    );
    let entry = fs::read_dir(lock.worktrees().outside().canonical_path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let name = entry.file_name();
    let name = name.to_str().unwrap();
    assert!(name.starts_with(".pending-"));
    assert_eq!(name.len(), 41);
    assert!(
        name[9..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let original = fs::metadata(entry.path()).unwrap();
    assert_eq!(original.nlink(), 1);
    assert_eq!(original.mode() & 0o7777, 0o600);
    let bytes = serde_json::to_vec(&expected).unwrap();
    assert_eq!(fs::read(entry.path()).unwrap(), bytes);
    let snapshot = prepared
        .snapshot
        .install_new(OsStr::new("inspected"))
        .unwrap();
    assert_eq!(snapshot.bytes(), bytes);
    assert_eq!(
        fs::metadata(
            lock.worktrees()
                .outside()
                .canonical_path()
                .join("inspected")
        )
        .unwrap()
        .ino(),
        original.ino()
    );
    assert!(!path(&lock, &expected).exists());
}

#[test]
fn pending_association_preparation_refuses_existing_bindings_and_changed_assertions_before_entropy()
{
    for established in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        if established {
            store(&lock, &expected).unwrap();
        }
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        drop(scope);
        drop(lock);
        if !established {
            fixture.linked().unwrap();
        }
        let discovery = fixture
            .discover(if established { "." } else { "branch" })
            .unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let scope = BindingScope::select(&lock, discovery).unwrap();
        let called = Cell::new(false);
        let result = scope.prepare_with(
            &assertion,
            &redactor,
            || {
                called.set(true);
                Ok(PENDING.to_owned())
            },
            |scope| {
                assertion
                    .require_current(scope, &redactor)
                    .map_err(Into::into)
            },
        );
        if established {
            assert!(matches!(result, Err(PreparationError::AlreadyEstablished)));
        } else {
            assert!(matches!(
                result,
                Err(PreparationError::Assertion(AssertionError::Changed))
            ));
        }
        assert!(!called.get());
        let discovery = fixture
            .discover(if established { "." } else { "branch" })
            .unwrap();
        let scope = BindingScope::select(&lock, discovery).unwrap();
        let public_result = scope.prepare_association(&assertion, &redactor);
        if established {
            assert!(matches!(
                public_result,
                Err(PreparationError::AlreadyEstablished)
            ));
        } else {
            assert!(matches!(
                public_result,
                Err(PreparationError::Assertion(AssertionError::Changed))
            ));
        }
        assert_eq!(
            fs::read_dir(lock.worktrees().outside().canonical_path())
                .unwrap()
                .count(),
            usize::from(established)
        );
        if established {
            assert_eq!(
                fs::read(path(&lock, &expected)).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
        }
    }
}

#[test]
fn pending_association_preparation_guards_each_dependent_step_and_never_returns_failed_state() {
    for failed in 1..=5 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let mut calls = 0;
        let result = scope.prepare_with(
            &assertion,
            &redactor,
            || Ok(PENDING.to_owned()),
            |scope| {
                calls += 1;
                if calls == failed {
                    fs::set_permissions(
                        fixture.scratch.join("data/bindings/lock"),
                        fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                }
                assertion
                    .require_current(scope, &redactor)
                    .map_err(Into::into)
            },
        );
        assert!(result.is_err(), "{failed}");
        assert_eq!(calls, failed);
        assert!(!path(&lock, &expected).exists());
        let pending = lock.worktrees().outside().canonical_path().join(PENDING);
        assert_eq!(pending.exists(), failed >= 3, "{failed}");
        if failed == 3 {
            assert_eq!(fs::metadata(pending).unwrap().len(), 0);
        } else if pending.exists() {
            assert_eq!(
                fs::read(pending).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
        }
    }
}

#[test]
fn pending_association_preparation_never_reuses_a_collision_or_ignores_entropy_failure() {
    for collision in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        if collision {
            let file = PrivateFile::create_new(lock.worktrees(), OsStr::new(PENDING)).unwrap();
            file.file().write_all(b"untouched old pending").unwrap();
        }
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let calls = Cell::new(0);
        let result = scope.prepare_with(
            &assertion,
            &redactor,
            || {
                if collision {
                    Ok(PENDING.to_owned())
                } else {
                    Err(getrandom::Error::UNSUPPORTED)
                }
            },
            |scope| {
                calls.set(calls.get() + 1);
                assertion
                    .require_current(scope, &redactor)
                    .map_err(Into::into)
            },
        );
        if collision {
            assert!(
                matches!(result, Err(PreparationError::File(PrivateFileError::Io(error))) if error.kind() == io::ErrorKind::AlreadyExists)
            );
            assert_eq!(calls.get(), 2);
            assert_eq!(
                fs::read(lock.worktrees().outside().canonical_path().join(PENDING)).unwrap(),
                b"untouched old pending"
            );
        } else {
            assert!(
                matches!(result, Err(PreparationError::Entropy(error)) if error == getrandom::Error::UNSUPPORTED)
            );
            assert_eq!(calls.get(), 1);
            assert!(
                fs::read_dir(lock.worktrees().outside().canonical_path())
                    .unwrap()
                    .next()
                    .is_none()
            );
        }
        assert!(!path(&lock, &expected).exists());
    }
}

#[test]
fn pending_association_preparation_retains_original_outer_associations_through_name_selection() {
    for changed in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let outer = fixture.ordinary().unwrap();
        let selected = fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &outer).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        assert!(!scope.is_established().unwrap());
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let result = scope.prepare_with(
            &assertion,
            &redactor,
            || {
                if changed {
                    let file = path(&lock, &outer);
                    let mut bytes = fs::read(&file).unwrap();
                    bytes.push(b'\n');
                    fs::write(file, bytes).unwrap();
                }
                Ok(PENDING.to_owned())
            },
            |scope| {
                assertion
                    .require_current(scope, &redactor)
                    .map_err(Into::into)
            },
        );
        if changed {
            assert!(matches!(result, Err(PreparationError::Assertion(_))));
            assert_eq!(
                fs::read_dir(lock.worktrees().outside().canonical_path())
                    .unwrap()
                    .count(),
                1
            );
        } else {
            let mut prepared = result.unwrap();
            assert!(!prepared.scope.is_established().unwrap());
            assert_eq!(prepared.scope.binding().unwrap(), &selected);
            assert_eq!(
                fs::read_dir(lock.worktrees().outside().canonical_path())
                    .unwrap()
                    .count(),
                2
            );
        }
        assert!(!path(&lock, &selected).exists());
    }
}

#[test]
fn pending_association_preparation_checks_the_created_file_again_before_body_writes() {
    for changed in ["mode", "links", "object"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let pending = lock.worktrees().outside().canonical_path().join(PENDING);
        let mut calls = 0;
        let result = scope.prepare_with(
            &assertion,
            &redactor,
            || Ok(PENDING.to_owned()),
            |scope| {
                calls += 1;
                assertion.require_current(scope, &redactor)?;
                if calls == 3 {
                    match changed {
                        "mode" => fs::set_permissions(&pending, fs::Permissions::from_mode(0o644))
                            .unwrap(),
                        "links" => {
                            fs::hard_link(&pending, fixture.scratch.join("pending-alias")).unwrap();
                        }
                        _ => {
                            fs::rename(&pending, pending.with_extension("original")).unwrap();
                            fs::copy(pending.with_extension("original"), &pending).unwrap();
                        }
                    }
                }
                Ok(())
            },
        );
        assert!(
            matches!(result, Err(PreparationError::Snapshot(_))),
            "{changed}"
        );
        assert_eq!(calls, 3);
        assert_eq!(fs::metadata(pending).unwrap().len(), 0);
    }
}
