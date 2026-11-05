use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::outside::binding_lock::{BindingLock, BindingLockError};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::scope::tests::{Fixture, path, store};
use oclank_core::permissions::RepositoryBinding;
use oclank_core::redact::Redactor;

fn pending(lock: &BindingLock) -> io::Result<PathBuf> {
    for entry in fs::read_dir(lock.worktrees().outside().canonical_path())? {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".pending-")
        {
            return Ok(entry.path());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no prepared pending file",
    ))
}

#[test]
fn asserted_association_installation_retains_the_prepared_object_and_all_original_scope_evidence() {
    for linked in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let outer = fixture.ordinary().unwrap();
        let expected = if linked {
            fixture.linked().unwrap()
        } else {
            outer.clone()
        };
        let discovery = fixture
            .discover(if linked { "branch/deep" } else { "deep/inside" })
            .unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        if linked {
            store(&lock, &outer).unwrap();
        }
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
        let pending = pending(&lock).unwrap();
        let original = fs::metadata(&pending).unwrap().ino();
        let bytes = fs::read(&pending).unwrap();
        let mut scope = prepared.install().unwrap();
        assert!(scope.is_established().unwrap());
        assert_eq!(scope.binding().unwrap(), &expected);
        assert_eq!(
            fs::metadata(path(&lock, &expected)).unwrap().ino(),
            original
        );
        assert_eq!(fs::read(path(&lock, &expected)).unwrap(), bytes);
        assert_eq!(RepositoryBinding::decode(&bytes).unwrap(), expected);
        assert!(!pending.exists());
        assertion.require_current(&mut scope, &redactor).unwrap();
        scope.sync_durable().unwrap();
        assert_eq!(
            fs::metadata(path(&lock, &expected)).unwrap().ino(),
            original
        );
        assert_eq!(
            fs::read_dir(lock.worktrees().outside().canonical_path())
                .unwrap()
                .count(),
            if linked { 2 } else { 1 }
        );
    }
}

#[test]
fn asserted_association_installation_public_entry_refuses_changed_assertion_scope_and_pending_file()
{
    for changed in [
        "asserted-alias",
        "lock",
        "locator",
        "pending-bytes",
        "pending-object",
        "appeared",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let alias = fixture.scratch.join("main-alias");
        symlink(&fixture.main, &alias).unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&alias, &redactor).unwrap();
        let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
        let pending = pending(&lock).unwrap();
        match changed {
            "asserted-alias" => {
                fs::remove_file(alias).unwrap();
                fs::create_dir(fixture.scratch.join("main-alias")).unwrap();
            }
            "lock" => fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap(),
            "locator" => {
                fs::rename(fixture.main.join(".git"), fixture.main.join("original-git")).unwrap();
            }
            "pending-bytes" => fs::write(&pending, b"changed").unwrap(),
            "pending-object" => {
                fs::rename(&pending, pending.with_extension("original")).unwrap();
                fs::copy(pending.with_extension("original"), &pending).unwrap();
            }
            _ => store(&lock, &expected).unwrap(),
        }
        let result = prepared.install();
        assert!(result.is_err(), "{changed}");
        if changed == "asserted-alias" {
            assert!(matches!(result, Err(InstallationError::Assertion(_))));
        }
        assert!(pending.exists(), "{changed}");
        assert_eq!(
            path(&lock, &expected).exists(),
            changed == "appeared",
            "{changed}"
        );
    }
}

#[test]
fn asserted_association_installation_guards_promotion_durability_and_final_return() {
    for failed in 1..=3 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
        let pending = pending(&lock).unwrap();
        let mut calls = 0;
        let result = prepared.install_with(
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
            BindingScope::sync_durable,
        );
        assert!(result.is_err(), "{failed}");
        assert_eq!(calls, failed);
        assert_eq!(pending.exists(), failed == 1);
        assert_eq!(path(&lock, &expected).exists(), failed >= 2);
    }
}

#[test]
fn asserted_association_installation_never_overwrites_or_adopts_a_target_racing_after_the_guard() {
    for same in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
        let pending = pending(&lock).unwrap();
        let raced = if same {
            expected.clone()
        } else {
            let mut wire = serde_json::to_value(&expected).unwrap();
            wire["git"]["git_dir"] = serde_json::json!("/different");
            RepositoryBinding::decode(&serde_json::to_vec(&wire).unwrap()).unwrap()
        };
        let original = Cell::new(0);
        let calls = Cell::new(0);
        let result = prepared.install_with(
            |scope| {
                calls.set(calls.get() + 1);
                assertion.require_current(scope, &redactor)?;
                store(&lock, &raced).unwrap();
                original.set(fs::metadata(path(&lock, &raced)).unwrap().ino());
                Ok(())
            },
            BindingScope::sync_durable,
        );
        assert!(
            matches!(result, Err(InstallationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Io(error)))) if error.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            fs::metadata(path(&lock, &raced)).unwrap().ino(),
            original.get()
        );
        assert_eq!(
            fs::read(path(&lock, &raced)).unwrap(),
            serde_json::to_vec(&raced).unwrap()
        );
        assert!(pending.exists());
    }
}

mod retention;
