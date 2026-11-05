use super::*;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::sources::{
    SourceKind,
    tests::{project, seed, source_path},
};
use crate::filesystem::identity::outside::scope::rules_lock::{RulesAccess, RulesLockError};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

const KINDS: [SourceKind; 4] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
    SourceKind::Project,
];

#[test]
fn durable_source_replacement_public_paths_advance_only_the_target_and_retain_all_other_originals()
{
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
            let before = KINDS.map(|kind| {
                let path = source_path(&fixture, &binding, kind);
                (
                    fs::metadata(&path).ok().map(|m| m.ino()),
                    fs::read(path).ok(),
                )
            });
            let sources = rules.collect_sources().unwrap();
            let prepared = sources
                .prepare_replacement(target, b"new".to_vec())
                .unwrap();
            let pending = fs::read_dir(fixture.scratch.join("data/rules"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .as_encoded_bytes()
                        .starts_with(b".pending-")
                })
                .unwrap();
            let inode = fs::metadata(&pending).unwrap().ino();
            let mut sources = prepared.install().unwrap();
            let contents = sources.contents().unwrap();
            for (index, kind) in KINDS.into_iter().enumerate() {
                let path = source_path(&fixture, &binding, kind);
                if kind == target.kind() {
                    assert_eq!(contents.get(kind), Some(b"new".as_slice()));
                    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
                } else {
                    assert_eq!(contents.get(kind), before[index].1.as_deref());
                    assert_eq!(fs::metadata(path).ok().map(|m| m.ino()), before[index].0);
                }
            }
            assert!(!pending.exists());
            sources.recheck().unwrap();
            sources.sync_durable().unwrap();
        }
    }
}

#[test]
fn durable_source_replacement_rejects_every_changed_original_before_installation() {
    for changed in 0..6 {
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
        let prepared = rules
            .collect_sources()
            .unwrap()
            .prepare_replacement(ReplacementTarget::Repository, b"new".to_vec())
            .unwrap();
        if let Some(kind) = KINDS.get(changed) {
            fs::write(source_path(&fixture, &binding, *kind), b"changed").unwrap();
        } else {
            let path = if changed == 4 {
                fixture.scratch.join("data/bindings/lock")
            } else {
                fixture
                    .scratch
                    .join("data/rules")
                    .join(format!("{}.lock", binding.repository_key().as_str()))
            };
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let called = Cell::new(false);
        let result = prepared.install_with(
            |_, _| {
                called.set(true);
                Err(SourceSnapshotError::Changed)
            },
            SourceSet::recheck,
            SourceSet::sync_durable,
        );
        assert!(result.is_err(), "{changed}");
        assert!(!called.get());
        assert_eq!(
            fs::read(source_path(&fixture, &binding, SourceKind::Repository)).unwrap(),
            if changed == 1 {
                b"changed".as_slice()
            } else {
                b"repository".as_slice()
            }
        );
    }
}

#[test]
fn durable_source_replacement_checks_unrelated_sources_and_both_locks_after_the_real_transition() {
    for changed in [0, 2, 3, 4, 5] {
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
        let prepared = rules
            .collect_sources()
            .unwrap()
            .prepare_replacement(ReplacementTarget::Repository, b"new".to_vec())
            .unwrap();
        let durable = Cell::new(false);
        let result = prepared.install_with(
            |pending, original| {
                let installed = pending.install_observed(original)?;
                if let Some(kind) = KINDS.get(changed) {
                    fs::write(source_path(&fixture, &binding, *kind), b"changed")?;
                } else {
                    let path = if changed == 4 {
                        fixture.scratch.join("data/bindings/lock")
                    } else {
                        fixture
                            .scratch
                            .join("data/rules")
                            .join(format!("{}.lock", binding.repository_key().as_str()))
                    };
                    fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
                }
                Ok(installed)
            },
            SourceSet::recheck,
            |_| {
                durable.set(true);
                Ok(())
            },
        );
        assert!(result.is_err(), "{changed}");
        assert!(!durable.get());
        assert_eq!(
            fs::read(source_path(&fixture, &binding, SourceKind::Repository)).unwrap(),
            b"new"
        );
    }
}

#[test]
fn durable_source_replacement_preserves_native_installation_and_durability_causes_without_rollback()
{
    for fail_install in [false, true] {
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
        let prepared = rules
            .collect_sources()
            .unwrap()
            .prepare_replacement(ReplacementTarget::Baseline, b"new".to_vec())
            .unwrap();
        let durable = Cell::new(false);
        let result = prepared.install_with(
            |pending, original| {
                let installed = pending.install_observed(original)?;
                if fail_install {
                    project(&binding, b"changed")?;
                    Err(io::Error::from_raw_os_error(13).into())
                } else {
                    Ok(installed)
                }
            },
            SourceSet::recheck,
            |sources| {
                durable.set(true);
                assert_eq!(
                    sources.contents()?.get(SourceKind::Baseline),
                    Some(b"new".as_slice())
                );
                project(&binding, b"changed").unwrap();
                Err(SourcesError::Lock(RulesLockError::Io(
                    io::Error::from_raw_os_error(13),
                )))
            },
        );
        assert_eq!(durable.get(), !fail_install);
        if fail_install {
            assert!(
                matches!(result, Err(ReplacementError::Sources(SourcesError::Trusted { kind: SourceKind::Baseline, source: SourceSnapshotError::Io(error) })) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(
                matches!(result, Err(ReplacementError::Sources(SourcesError::Lock(RulesLockError::Io(error)))) if error.raw_os_error() == Some(13))
            );
        }
        assert_eq!(
            fs::read(source_path(&fixture, &binding, SourceKind::Baseline)).unwrap(),
            b"new"
        );
    }
}

#[test]
fn durable_source_replacement_requires_complete_updated_durability_and_final_original_checks() {
    for changed in [false, true] {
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
        let prepared = rules
            .collect_sources()
            .unwrap()
            .prepare_replacement(ReplacementTarget::Repository, b"new".to_vec())
            .unwrap();
        let called = Cell::new(false);
        let result = prepared.install_with(
            SyncedPendingSourceSnapshot::install_observed,
            SourceSet::recheck,
            |sources| {
                called.set(true);
                sources.sync_durable()?;
                if changed {
                    project(&binding, b"changed").unwrap();
                }
                Ok(())
            },
        );
        assert!(called.get());
        assert_eq!(result.is_err(), changed);
    }
}
