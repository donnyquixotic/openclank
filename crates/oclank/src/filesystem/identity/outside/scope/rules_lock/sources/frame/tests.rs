use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use crate::filesystem::identity::outside::source_snapshot::SourceSnapshot;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> Result<Option<Fixture>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "source frame requires the native private profile"
        );
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn source_set_frame_checks_all_originals_once_in_one_complete_graph() {
    for depth in [0, 3, 9] {
        for present in [false, true] {
            let Some(fixture) = fixture().unwrap() else {
                return;
            };
            let relative = std::iter::repeat_n("d", depth)
                .collect::<Vec<_>>()
                .join("/");
            fs::create_dir_all(fixture.main.join(&relative)).unwrap();
            let discovery = fixture.discover(&relative).unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let binding = fixture.ordinary().unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
            if present {
                seed(&mut rules).unwrap();
                project(&binding, b"project").unwrap();
            }
            let mut sources = rules.collect_sources().unwrap();
            for _ in 0..2 {
                let queries = Cell::new(0);
                let count = OpenCountScope::start().unwrap();
                sources
                    .observations
                    .as_mut()
                    .unwrap()
                    .recheck_controlled(
                        sources.lock,
                        VerificationControl::with_query_hook(
                            deadline(),
                            &CancellationToken::new(),
                            &|| queries.set(queries.get() + 1),
                        ),
                    )
                    .unwrap();
                let count = count.finish_counts().unwrap();
                assert_eq!(
                    count.directories,
                    2 * u64::try_from(native_opens() * (depth + if present { 10 } else { 9 }))
                        .unwrap()
                );
                assert_eq!(count.entries, if present { 15 } else { 7 });
                assert_eq!(
                    queries.get(),
                    if present {
                        20 * native_queries() + 131
                    } else {
                        18 * native_queries() + 73
                    } + (2 * native_queries() + 2) * depth
                );
            }
        }
    }
}

#[test]
fn source_set_frame_cancels_every_actual_query_without_reusing_success() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let mut sources = rules.collect_sources().unwrap();
    let total = Cell::new(0);
    sources
        .observations
        .as_mut()
        .unwrap()
        .recheck_controlled(
            sources.lock,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                total.set(total.get() + 1);
            }),
        )
        .unwrap();
    assert_eq!(total.get(), 20 * native_queries() + 131);
    for stop in 1..=total.get() {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = sources.observations.as_mut().unwrap().recheck_controlled(
            sources.lock,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            }),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .ends_with(&VerificationError::Cancelled.to_string()),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        sources
            .observations
            .as_mut()
            .unwrap()
            .recheck_controlled(
                sources.lock,
                VerificationControl::bounded(deadline(), &cancel)
            )
            .unwrap_err()
            .to_string(),
        VerificationError::Cancelled.to_string()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn source_set_frame_preserves_every_kind_exact_bytes_and_permanent_invalidation() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        for bytes in [b"changed".as_slice(), b"", b"repository-and-more"] {
            let Some(fixture) = fixture().unwrap() else {
                return;
            };
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let binding = fixture.ordinary().unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
            seed(&mut rules).unwrap();
            project(&binding, b"project").unwrap();
            let path = source_path(&fixture, &binding, kind);
            let original = fs::read(&path).unwrap();
            let mut sources = rules.collect_sources().unwrap();
            fs::write(&path, bytes).unwrap();
            let error = sources.recheck().unwrap_err();
            match kind {
                SourceKind::Project => assert!(matches!(
                    error,
                    SourcesError::Project(ProjectSourceError::Changed)
                )),
                _ => assert!(
                    matches!(error, SourcesError::Trusted { kind: actual, source: super::super::SourceSnapshotError::Changed } if actual == kind)
                ),
            }
            fs::write(&path, original).unwrap();
            assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
        }
    }
}

#[test]
fn source_set_frame_keeps_each_precise_absence_and_never_adopts_new_entries() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        for shape in ["file", "directory", "symlink"] {
            for project_directory in [false, true] {
                let Some(fixture) = fixture().unwrap() else {
                    return;
                };
                let discovery = fixture.discover(".").unwrap();
                let lock = fixture.lock(&discovery).unwrap();
                let binding = fixture.ordinary().unwrap();
                store(&lock, &binding).unwrap();
                let mut scope = BindingScope::select(&lock, discovery).unwrap();
                let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
                if project_directory {
                    fs::create_dir(fixture.main.join(".oclank")).unwrap();
                }
                let mut path = source_path(&fixture, &binding, kind);
                if kind == SourceKind::Project && !project_directory {
                    path = fixture.main.join(".oclank");
                }
                let mut sources = rules.collect_sources().unwrap();
                match shape {
                    "file" => fs::write(&path, b"not parsed").unwrap(),
                    "directory" => fs::create_dir(&path).unwrap(),
                    _ => symlink("missing-target", &path).unwrap(),
                }
                match sources.recheck().unwrap_err() {
                    SourcesError::Trusted {
                        kind: actual,
                        source: super::super::SourceSnapshotError::Changed,
                    } => assert_eq!(actual, kind),
                    SourcesError::Project(ProjectSourceError::Changed) => {
                        assert_eq!(kind, SourceKind::Project);
                    }
                    error => panic!("{kind:?}/{shape}: {error:?}"),
                }
                assert!(sources.observations.is_none());
            }
        }
    }
}

#[test]
fn source_set_frame_closes_original_scope_rules_and_project_after_the_last_leaf() {
    for change in [
        "objects",
        "binding-lock",
        "rules-mode",
        "project-parent",
        "unrelated",
    ] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let queries = Cell::new(0);
        let result = sources.observations.as_mut().unwrap().recheck_controlled(
            sources.lock,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 10 * native_queries() + 118 {
                    match change {
                        "objects" => fs::rename(
                            fixture.main.join(".git/objects"),
                            fixture.main.join(".git/old-objects"),
                        )
                        .unwrap(),
                        "binding-lock" => fs::set_permissions(
                            fixture.scratch.join("data/bindings/lock"),
                            fs::Permissions::from_mode(0o644),
                        )
                        .unwrap(),
                        "rules-mode" => fs::set_permissions(
                            fixture.scratch.join("data/rules"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap(),
                        "project-parent" => fs::rename(
                            fixture.main.join(".oclank"),
                            fixture.main.join("old-project"),
                        )
                        .unwrap(),
                        _ => fs::write(fixture.main.join("unrelated"), b"okay").unwrap(),
                    }
                }
            }),
        );
        match change {
            "objects" => assert!(matches!(
                result,
                Err(SourcesError::Lock(RulesLockError::Scope(
                    ScopeError::Discovery(_)
                )))
            )),
            "binding-lock" => assert!(matches!(
                result,
                Err(SourcesError::Lock(RulesLockError::Scope(ScopeError::Lock(
                    _
                ))))
            )),
            "rules-mode" => assert!(matches!(
                result,
                Err(SourcesError::Lock(RulesLockError::Directory(_)))
            )),
            "project-parent" => assert!(matches!(
                result,
                Err(SourcesError::Project(ProjectSourceError::Identity(_)))
            )),
            _ => {
                result.unwrap();
                assert_eq!(queries.get(), 20 * native_queries() + 131);
            }
        }
    }
}

#[test]
fn source_set_frame_byte_mismatch_waits_for_closing_and_skips_later_source_io() {
    for change in ["objects", "rules-mode", "later-file", "unrelated"] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        fs::write(
            source_path(&fixture, &binding, SourceKind::Global),
            b"GLOBAL",
        )
        .unwrap();
        if change == "later-file" {
            fs::remove_file(source_path(&fixture, &binding, SourceKind::Repository)).unwrap();
        }
        let queries = Cell::new(0);
        let result = sources.observations.as_mut().unwrap().recheck_controlled(
            sources.lock,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 10 * native_queries() + 66 {
                    match change {
                        "objects" => fs::rename(
                            fixture.main.join(".git/objects"),
                            fixture.main.join(".git/old-objects"),
                        )
                        .unwrap(),
                        "rules-mode" => fs::set_permissions(
                            fixture.scratch.join("data/rules"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap(),
                        _ => {}
                    }
                }
            }),
        );
        match change {
            "objects" => assert!(matches!(
                result,
                Err(SourcesError::Lock(RulesLockError::Scope(
                    ScopeError::Discovery(_)
                )))
            )),
            "rules-mode" => assert!(matches!(
                result,
                Err(SourcesError::Lock(RulesLockError::Directory(_)))
            )),
            _ => {
                assert!(matches!(
                    result,
                    Err(SourcesError::Trusted {
                        kind: SourceKind::Global,
                        source: super::super::SourceSnapshotError::Changed
                    })
                ));
                assert_eq!(queries.get(), 20 * native_queries() + 86);
            }
        }
    }
}

#[test]
fn source_set_frame_native_failure_keeps_its_kind_before_late_cancellation() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        fs::remove_file(source_path(&fixture, &binding, kind)).unwrap();
        let stop = match kind {
            SourceKind::Global => 10 * native_queries() + 57,
            SourceKind::Repository => 10 * native_queries() + 74,
            SourceKind::Baseline => 10 * native_queries() + 91,
            SourceKind::Project => 10 * native_queries() + 108,
        };
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let result = sources.observations.as_mut().unwrap().recheck_controlled(
            sources.lock,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            }),
        );
        assert_eq!(queries.get(), stop);
        match kind {
            SourceKind::Project => assert!(matches!(
                result,
                Err(SourcesError::Project(ProjectSourceError::Changed))
            )),
            _ => assert!(
                matches!(result, Err(SourcesError::Trusted { kind: actual, source: super::super::SourceSnapshotError::File(PrivateFileError::Changed) }) if actual == kind)
            ),
        }
    }
}

#[test]
fn source_set_frame_refuses_fresh_private_parent_before_io_and_controls_take_priority() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let foreign = crate::filesystem::identity::outside::private::PrivateDirectory::open(
        lock.data(),
        std::ffi::OsStr::new("rules"),
        crate::filesystem::identity::protection::InvocationUser::capture(),
    )
    .unwrap();
    let mut sources = rules.collect_sources().unwrap();
    let global = &mut sources.observations.as_mut().unwrap().global;
    let replacement = SourceSnapshot::open(&foreign, std::ffi::OsStr::new("global.toml")).unwrap();
    let original = std::mem::replace(global, replacement);
    for stopped in [false, true] {
        let cancel = CancellationToken::new();
        if stopped {
            cancel.cancel();
        }
        let count = OpenCountScope::start().unwrap();
        let error = sources
            .observations
            .as_mut()
            .unwrap()
            .recheck_controlled(
                sources.lock,
                VerificationControl::bounded(deadline(), &cancel),
            )
            .unwrap_err();
        if stopped {
            assert_eq!(error.to_string(), VerificationError::Cancelled.to_string());
        } else {
            assert!(matches!(
                error,
                SourcesError::Trusted {
                    kind: SourceKind::Global,
                    source: super::super::SourceSnapshotError::File(PrivateFileError::Changed)
                }
            ));
        }
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
    sources.observations.as_mut().unwrap().global = original;
    sources.recheck().unwrap();
}
