use super::*;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

mod cost;

const PENDING: &str = ".pending-00000000000000000000000000000001";

#[test]
fn guarded_source_preparation_public_paths_seal_random_pending_bytes_without_advancing_any_slot() {
    for target in [ReplacementTarget::Repository, ReplacementTarget::Baseline] {
        for present in [false, true] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
            if present {
                seed(&mut rules).unwrap();
            }
            project(&binding, b"project").unwrap();
            let before = [
                SourceKind::Global,
                SourceKind::Repository,
                SourceKind::Baseline,
            ]
            .map(|kind| {
                fs::metadata(source_path(&fixture, &binding, kind))
                    .ok()
                    .map(|m| m.ino())
            });
            let sources = rules.collect_sources().unwrap();
            let mut prepared = sources
                .prepare_replacement(target, b"new".to_vec())
                .unwrap();
            assert_eq!(prepared.target, target);
            for (index, kind) in [
                SourceKind::Global,
                SourceKind::Repository,
                SourceKind::Baseline,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(
                    fs::metadata(source_path(&fixture, &binding, kind))
                        .ok()
                        .map(|m| m.ino()),
                    before[index]
                );
                assert_eq!(
                    prepared.sources.contents().unwrap().get(kind).is_some(),
                    present
                );
            }
            let names = fs::read_dir(fixture.scratch.join("data/rules"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name.as_encoded_bytes().starts_with(b".pending-"))
                .collect::<Vec<_>>();
            assert_eq!(names.len(), 1);
            let name = names[0].as_encoded_bytes();
            assert_eq!(name.len(), 41);
            assert!(name[9..].iter().all(u8::is_ascii_hexdigit));
            assert!(!name[9..].iter().any(u8::is_ascii_uppercase));
            let path = fixture.scratch.join("data/rules").join(&names[0]);
            assert_eq!(fs::read(&path).unwrap(), b"new");
            let inode = fs::metadata(&path).unwrap().ino();
            assert_eq!(fs::metadata(&path).unwrap().nlink(), 1);
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
            let originals = prepared.sources.observations.take().unwrap();
            let original = match target {
                ReplacementTarget::Repository => originals.repository,
                ReplacementTarget::Baseline => originals.baseline,
            };
            let mut installed = prepared.snapshot.install_observed(original).unwrap();
            installed.recheck().unwrap();
            assert_eq!(installed.bytes(), Some(b"new".as_slice()));
            assert_eq!(
                fs::metadata(source_path(&fixture, &binding, target.kind()))
                    .unwrap()
                    .ino(),
                inode
            );
            assert!(!path.exists());
        }
    }
}

#[test]
fn guarded_source_preparation_rejects_shared_access_and_oversized_bytes_before_entropy_or_creation()
{
    for shared in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let access = if shared {
            RulesAccess::Shared
        } else {
            RulesAccess::Exclusive
        };
        let mut rules = scope.acquire_rules_lock(access).unwrap();
        let sources = rules.collect_sources().unwrap();
        let called = Cell::new(false);
        let result = sources.prepare_with(
            ReplacementTarget::Repository,
            vec![b'x'; MAX_SOURCE_BYTES + 1],
            || {
                called.set(true);
                Ok(PENDING.to_owned())
            },
            RulesLock::sync_durable,
            SourceSet::recheck,
        );
        if shared {
            assert!(matches!(result, Err(ReplacementError::ExclusiveRequired)));
        } else {
            assert!(matches!(
                result,
                Err(ReplacementError::Snapshot(SourceSnapshotError::TooLarge))
            ));
        }
        assert!(!called.get());
        assert!(!fixture.scratch.join("data/rules").join(PENDING).exists());
    }
}

#[test]
fn guarded_source_preparation_checks_all_original_sources_after_each_successful_operation() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        for failed in 1..=6 {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
            seed(&mut rules).unwrap();
            project(&binding, b"project").unwrap();
            let sources = rules.collect_sources().unwrap();
            let calls = Cell::new(0);
            let result = sources.prepare_with(
                ReplacementTarget::Repository,
                b"new".to_vec(),
                || Ok(PENDING.to_owned()),
                RulesLock::sync_durable,
                |sources| {
                    calls.set(calls.get() + 1);
                    if calls.get() == failed {
                        fs::write(source_path(&fixture, &binding, kind), b"changed").unwrap();
                    }
                    sources.recheck()
                },
            );
            assert!(result.is_err(), "{kind:?} {failed}");
            assert_eq!(calls.get(), failed);
            let pending = fixture.scratch.join("data/rules").join(PENDING);
            if failed < 4 {
                assert!(!pending.exists());
            } else {
                assert_eq!(
                    fs::read(pending).unwrap(),
                    if failed == 4 {
                        b"".as_slice()
                    } else {
                        b"new".as_slice()
                    }
                );
            }
        }
    }
}

#[test]
fn guarded_source_preparation_preserves_entropy_failures_and_existing_pending_collisions() {
    for collision in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        let path = fixture.scratch.join("data/rules").join(PENDING);
        if collision {
            fs::write(&path, b"racer").unwrap();
        }
        let sources = rules.collect_sources().unwrap();
        let result = sources.prepare_with(
            ReplacementTarget::Baseline,
            b"new".to_vec(),
            || {
                if collision {
                    Ok(PENDING.to_owned())
                } else {
                    Err(getrandom::Error::UNSUPPORTED)
                }
            },
            RulesLock::sync_durable,
            SourceSet::recheck,
        );
        if collision {
            assert!(matches!(result, Err(ReplacementError::PendingCollision)));
            assert_eq!(fs::read(path).unwrap(), b"racer");
        } else {
            assert!(
                matches!(result, Err(ReplacementError::Entropy(error)) if error == getrandom::Error::UNSUPPORTED)
            );
            assert!(!path.exists());
        }
    }
}

#[test]
fn guarded_source_preparation_rechecks_binding_and_rules_locks_before_pending_writes() {
    for binding_lock in [false, true] {
        for failed in [1, 2, 3, 4, 5, 6] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
            let sources = rules.collect_sources().unwrap();
            let path = if binding_lock {
                fixture.scratch.join("data/bindings/lock")
            } else {
                fixture
                    .scratch
                    .join("data/rules")
                    .join(format!("{}.lock", binding.repository_key().as_str()))
            };
            let calls = Cell::new(0);
            let result = sources.prepare_with(
                ReplacementTarget::Baseline,
                b"new".to_vec(),
                || Ok(PENDING.to_owned()),
                RulesLock::sync_durable,
                |sources| {
                    calls.set(calls.get() + 1);
                    if calls.get() == failed {
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
                    }
                    sources.recheck()
                },
            );
            assert!(result.is_err(), "{binding_lock} {failed}");
            assert_eq!(calls.get(), failed);
        }
    }
}

#[test]
fn guarded_source_preparation_requires_complete_binding_durability_before_entropy_or_creation() {
    for fail in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        project(&binding, b"project").unwrap();
        let sources = rules.collect_sources().unwrap();
        let durable = Cell::new(false);
        let entropy = Cell::new(false);
        let result = sources.prepare_with(
            ReplacementTarget::Repository,
            b"new".to_vec(),
            || {
                assert!(durable.get());
                entropy.set(true);
                Ok(PENDING.to_owned())
            },
            |lock| {
                durable.set(true);
                if fail {
                    project(&binding, b"changed").unwrap();
                    Err(RulesLockError::Io(io::Error::from_raw_os_error(13)))
                } else {
                    lock.sync_durable()
                }
            },
            SourceSet::recheck,
        );
        assert!(durable.get());
        assert_eq!(entropy.get(), !fail);
        if fail {
            assert!(
                matches!(result, Err(ReplacementError::Lock(RulesLockError::Io(error))) if error.raw_os_error() == Some(13))
            );
            assert!(!fixture.scratch.join("data/rules").join(PENDING).exists());
        } else {
            assert!(result.is_ok());
        }
    }
}
