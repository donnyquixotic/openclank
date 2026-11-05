use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::*;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};

#[test]
fn source_set_durability_repeats_complete_original_present_and_absent_proofs_without_rewriting() {
    for present in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        if present {
            seed(&mut rules).unwrap();
        }
        project(&binding, b"project").unwrap();
        let kinds = [
            SourceKind::Global,
            SourceKind::Repository,
            SourceKind::Baseline,
        ];
        let before = kinds.map(|kind| {
            fs::metadata(source_path(&fixture, &binding, kind))
                .ok()
                .map(|m| m.ino())
        });
        let mut sources = rules.collect_sources().unwrap();
        for _ in 0..2 {
            let calls = Cell::new(0);
            sources
                .sync_with(
                    |source| {
                        calls.set(calls.get() + 1);
                        source.sync_durable()
                    },
                    |lock| {
                        calls.set(calls.get() + 1);
                        lock.sync_durable()
                    },
                )
                .unwrap();
            assert_eq!(calls.get(), 4);
            sources.sync_durable().unwrap();
        }
        let view = sources.contents().unwrap();
        for (index, kind) in kinds.into_iter().enumerate() {
            assert_eq!(view.get(kind).is_some(), present);
            assert_eq!(
                fs::metadata(source_path(&fixture, &binding, kind))
                    .ok()
                    .map(|m| m.ino()),
                before[index]
            );
        }
        assert_eq!(view.get(SourceKind::Project), Some(b"project".as_slice()));
    }
}

#[test]
fn source_set_durability_checks_the_entire_context_between_every_successful_operation() {
    for binding_change in [false, true] {
        for changed in 0..=4 {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
            seed(&mut rules).unwrap();
            project(&binding, b"project").unwrap();
            let mut sources = rules.collect_sources().unwrap();
            let calls = Cell::new(0);
            let mutate = || {
                if binding_change {
                    fs::set_permissions(
                        fixture.scratch.join("data/bindings/lock"),
                        fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                } else {
                    project(&binding, b"changed").unwrap();
                }
            };
            if changed == 0 {
                mutate();
            }
            let after = || {
                calls.set(calls.get() + 1);
                if calls.get() == changed {
                    mutate();
                }
            };
            let result = sources.sync_with(
                |source| {
                    source.sync_durable()?;
                    after();
                    Ok(())
                },
                |lock| {
                    lock.sync_durable()?;
                    after();
                    Ok(())
                },
            );
            assert!(result.is_err(), "{binding_change} {changed}");
            assert_eq!(calls.get(), changed);
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            project(&binding, b"project").unwrap();
            assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
        }
    }
}

#[test]
fn source_set_durability_preserves_each_native_sync_cause_and_permanently_stops_after_failure() {
    for failed in 1..=4 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let calls = Cell::new(0);
        let result = sources.sync_with(
            |source| {
                calls.set(calls.get() + 1);
                if calls.get() == failed {
                    project(&binding, b"changed").unwrap();
                    Err(SourceSnapshotError::Io(io::Error::from_raw_os_error(13)))
                } else {
                    source.sync_durable()
                }
            },
            |lock| {
                calls.set(calls.get() + 1);
                if failed == 4 {
                    project(&binding, b"changed").unwrap();
                    Err(RulesLockError::Io(io::Error::from_raw_os_error(13)))
                } else {
                    lock.sync_durable()
                }
            },
        );
        match (failed, result.unwrap_err()) {
            (
                1..=3,
                SourcesError::Trusted {
                    kind,
                    source: SourceSnapshotError::Io(error),
                },
            ) => {
                assert_eq!(
                    kind,
                    [
                        SourceKind::Global,
                        SourceKind::Repository,
                        SourceKind::Baseline
                    ][failed - 1]
                );
                assert_eq!(error.raw_os_error(), Some(13));
            }
            (4, SourcesError::Lock(RulesLockError::Io(error))) => {
                assert_eq!(error.raw_os_error(), Some(13));
            }
            other => panic!("unexpected sync cause: {other:?}"),
        }
        assert_eq!(calls.get(), failed);
        project(&binding, b"project").unwrap();
        assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
        let reached = Cell::new(false);
        assert!(matches!(
            sources.sync_with(
                |_| {
                    reached.set(true);
                    Ok(())
                },
                |_| {
                    reached.set(true);
                    Ok(())
                }
            ),
            Err(SourcesError::Invalidated)
        ));
        assert!(!reached.get());
    }
}

#[test]
fn source_set_durability_retries_visible_equivalent_sources_after_two_failures_without_rewrite() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let binding = fixture.ordinary().unwrap();
    {
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
    }
    let kinds = [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
    ];
    let originals = kinds.map(|kind| {
        let path = source_path(&fixture, &binding, kind);
        (fs::metadata(&path).unwrap().ino(), fs::read(path).unwrap())
    });
    for attempt in 0..3 {
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let result = sources.sync_with(SourceSnapshot::sync_durable, |lock| {
            if attempt < 2 {
                Err(RulesLockError::Io(io::Error::from_raw_os_error(13)))
            } else {
                lock.sync_durable()
            }
        });
        if attempt < 2 {
            assert!(result.is_err());
            assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
        } else {
            result.unwrap();
            sources.sync_durable().unwrap();
            sources.contents().unwrap();
        }
        for (index, kind) in kinds.into_iter().enumerate() {
            let path = source_path(&fixture, &binding, kind);
            assert_eq!(fs::metadata(&path).unwrap().ino(), originals[index].0);
            assert_eq!(fs::read(path).unwrap(), originals[index].1);
        }
    }
}

#[test]
fn source_set_durability_public_entry_refuses_changed_sources_or_binding_without_cached_success() {
    for changed in [
        Some(SourceKind::Global),
        Some(SourceKind::Repository),
        Some(SourceKind::Baseline),
        Some(SourceKind::Project),
        None,
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        sources.sync_durable().unwrap();
        if let Some(kind) = changed {
            fs::write(source_path(&fixture, &binding, kind), b"changed").unwrap();
        } else {
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }
        assert!(sources.sync_durable().is_err());
        assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
    }
}
