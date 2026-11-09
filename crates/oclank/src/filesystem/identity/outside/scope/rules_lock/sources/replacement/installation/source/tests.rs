use super::super::super::SourceKind;
use super::*;
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::frame::PendingVerification;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::fs::symlink;

fn fixture() -> Option<Fixture> {
    let selected = Fixture::new().unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(selected.is_some());
    }
    selected
}

#[test]
fn source_installation_complete_checks_every_source_and_lock() {
    for present in [false, true] {
        for target in [ReplacementTarget::Repository, ReplacementTarget::Baseline] {
            for stopped in 1..=if present { 43 } else { 20 } {
                for changed in 0..6 {
                    let Some(fixture) = fixture() else { return };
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
                    let prepared = rules
                        .collect_sources()
                        .unwrap()
                        .prepare_replacement(target, b"proposed".to_vec())
                        .unwrap();
                    let PreparedReplacement {
                        mut sources,
                        snapshot,
                        ..
                    } = prepared;
                    let Observations {
                        global,
                        repository,
                        baseline,
                        mut project,
                    } = sources.observations.take().unwrap();
                    let (original, other) = match target {
                        ReplacementTarget::Repository => (repository, baseline),
                        ReplacementTarget::Baseline => (baseline, repository),
                    };
                    let kinds = [
                        SourceKind::Global,
                        SourceKind::Repository,
                        SourceKind::Baseline,
                        SourceKind::Project,
                    ];
                    let changed_path = match changed {
                        0..=3 => source_path(&fixture, &binding, kinds[changed]),
                        4 => fixture.scratch.join("data/bindings/lock"),
                        5 => fixture.scratch.join(format!(
                            "data/rules/{}.lock",
                            binding.repository_key().as_str()
                        )),
                        _ => unreachable!(),
                    };
                    let PendingVerification::Materialized { file, .. } = snapshot.verification()
                    else {
                        panic!("prepared snapshot is not materialized");
                    };
                    let pending_path = fixture.scratch.join("data/rules").join(file.name());
                    let calls = Cell::new(0);
                    let error = snapshot
                        .install_for_sources(
                            original,
                            |observation: InstallationObservation<'_>| {
                                calls.set(calls.get() + 1);
                                if calls.get() == stopped {
                                    if changed < 4 {
                                        fs::write(&changed_path, b"changed").unwrap();
                                    } else {
                                        fs::set_permissions(
                                            &changed_path,
                                            fs::Permissions::from_mode(0o644),
                                        )
                                        .unwrap();
                                    }
                                }
                                check_observation(
                                    target,
                                    sources.lock,
                                    [&global, &other],
                                    &mut project,
                                    observation,
                                )
                                .map_err(ReplacementError::from)
                            },
                        )
                        .err()
                        .unwrap();
                    assert_changed_owner(error, changed, kinds);
                    assert_eq!(calls.get(), stopped);
                    assert_eq!(
                        pending_path.exists(),
                        stopped < if present { 14 } else { 8 }
                    );
                    assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
                }
            }
        }
    }
}

#[test]
fn source_installation_complete_native_failure_keeps_target_cause_over_changed_other_sources() {
    for present in [false, true] {
        for target in [ReplacementTarget::Repository, ReplacementTarget::Baseline] {
            for raced_target in [false, true] {
                if present && raced_target {
                    continue;
                }
                let Some(fixture) = fixture() else { return };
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
                let prepared = rules
                    .collect_sources()
                    .unwrap()
                    .prepare_replacement(target, b"proposed".to_vec())
                    .unwrap();
                let PreparedReplacement {
                    mut sources,
                    snapshot,
                    ..
                } = prepared;
                let target_path = source_path(&fixture, &binding, target.kind());
                let global_path = source_path(&fixture, &binding, SourceKind::Global);
                let Observations {
                    global,
                    repository,
                    baseline,
                    mut project,
                } = sources.observations.take().unwrap();
                let (original, other) = match target {
                    ReplacementTarget::Repository => (repository, baseline),
                    ReplacementTarget::Baseline => (baseline, repository),
                };
                let calls = Cell::new(0);
                let native_pre = if present { 13 } else { 7 };
                let error = snapshot
                    .install_for_sources(original, |observation: InstallationObservation<'_>| {
                        calls.set(calls.get() + 1);
                        check_observation(
                            target,
                            sources.lock,
                            [&global, &other],
                            &mut project,
                            observation,
                        )?;
                        if calls.get() == native_pre {
                            fs::write(&global_path, b"changed").unwrap();
                            if raced_target {
                                fs::write(&target_path, b"raced").unwrap();
                            } else if let InstallationObservation::Before {
                                pending: PendingVerification::Materialized { file, .. },
                                ..
                            } = observation
                            {
                                fs::remove_file(
                                    file.parent().outside().canonical_path().join(file.name()),
                                )
                                .unwrap();
                            }
                        }
                        Ok::<(), ReplacementError>(())
                    })
                    .err()
                    .unwrap();
                assert!(
                    matches!(error, ReplacementError::File(PrivateFileError::Io(ref error)) if error.raw_os_error() == Some(if raced_target { 17 } else { 2 }))
                );
                assert_eq!(calls.get(), native_pre);
                if raced_target {
                    assert_eq!(fs::read(target_path).unwrap(), b"raced");
                } else {
                    assert_eq!(target_path.exists(), present);
                }
            }
        }
    }
}

#[test]
fn source_installation_complete_retains_old_bytes_profile_and_absence_through_the_final_cut() {
    for changed in 0..4 {
        let Some(fixture) = fixture() else { return };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let target = ReplacementTarget::Repository;
        let mut old_writer = fs::OpenOptions::new()
            .write(true)
            .open(source_path(&fixture, &binding, target.kind()))
            .unwrap();
        let prepared = rules
            .collect_sources()
            .unwrap()
            .prepare_replacement(target, b"proposed".to_vec())
            .unwrap();
        let PreparedReplacement {
            mut sources,
            snapshot,
            ..
        } = prepared;
        let Observations {
            global,
            repository,
            baseline,
            mut project,
        } = sources.observations.take().unwrap();
        let calls = Cell::new(0);
        let error = snapshot
            .install_for_sources(repository, |observation: InstallationObservation<'_>| {
                calls.set(calls.get() + 1);
                if let InstallationObservation::After {
                    retired,
                    parent,
                    pending_name,
                    ..
                } = observation
                {
                    assert!(retired.is_some());
                    if calls.get() == 43 {
                        let pending_path = parent.outside().canonical_path().join(pending_name);
                        match changed {
                            0 => old_writer.write_all(b"bad").unwrap(),
                            1 => old_writer
                                .set_permissions(fs::Permissions::from_mode(0o644))
                                .unwrap(),
                            2 => fs::write(&pending_path, b"reappeared").unwrap(),
                            3 => symlink("missing", &pending_path).unwrap(),
                            _ => unreachable!(),
                        }
                    }
                }
                check_observation(
                    target,
                    sources.lock,
                    [&global, &baseline],
                    &mut project,
                    observation,
                )
                .map_err(ReplacementError::from)
            })
            .err()
            .unwrap();
        assert!(matches!(
            error,
            ReplacementError::Sources(SourcesError::Trusted {
                kind: SourceKind::Repository,
                ..
            })
        ));
        assert_eq!(calls.get(), 43);
    }
}

fn assert_changed_owner(error: ReplacementError, changed: usize, kinds: [SourceKind; 4]) {
    match error {
        ReplacementError::Sources(SourcesError::Trusted { kind, .. }) => {
            assert!(changed < 4);
            assert_eq!(kind, kinds[changed]);
        }
        ReplacementError::Sources(SourcesError::Project(_)) => {
            assert_eq!(changed, 3);
        }
        ReplacementError::Sources(SourcesError::Lock(_)) => assert!(changed >= 4),
        error => panic!("source or lock attribution lost: {error:?}"),
    }
}
