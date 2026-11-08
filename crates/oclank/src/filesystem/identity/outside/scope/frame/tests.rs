use super::super::tests::{Fixture, store};
use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> Result<Option<Fixture>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "scope frame requires the native private profile"
        );
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn scope_frame_shares_the_complete_original_union_with_one_body_read_per_association() {
    for depth in [0, 3, 9] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let relative = std::iter::repeat_n("d", depth)
            .collect::<Vec<_>>()
            .join("/");
        fs::create_dir_all(fixture.main.join(&relative)).unwrap();
        let discovery = fixture.discover(&relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let nodes = {
            let inputs = scope.verification().unwrap();
            let roots = inputs.original_directories().unwrap();
            let mut nodes = std::collections::HashSet::new();
            for root in inputs
                .lock
                .data()
                .dependencies()
                .into_iter()
                .chain([inputs.lock.worktrees().outside().native.as_ref()])
                .chain(roots.iter().map(ScopeRoot::directory))
            {
                let mut next = Some(root);
                while let Some(directory) = next {
                    if !nodes.insert(std::ptr::from_ref(directory)) {
                        break;
                    }
                    next = directory.original_anchor();
                }
            }
            nodes.len()
        };
        assert_eq!(nodes, depth + 8);
        for _ in 0..2 {
            let queries = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            scope
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| queries.set(queries.get() + 1),
                ))
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                2 * u64::try_from(native_opens() * (depth + 8)).unwrap()
            );
            assert_eq!(count.entries, 6);
            assert_eq!(
                queries.get(),
                16 * native_queries() + 58 + (2 * native_queries() + 2) * depth
            );
            assert_eq!(scope.observations.len(), depth + 2);
        }
    }
}

#[test]
fn scope_frame_cancels_every_actual_query_and_preempts_without_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    for stop in 1..=16 * native_queries() + 58 {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let error = scope
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            VerificationError::Cancelled.to_string(),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        scope
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
            .to_string(),
        VerificationError::Cancelled.to_string()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn scope_frame_closes_all_original_components_after_the_last_absence_query() {
    for change in ["objects", "data", "lock", "namespace", "unrelated"] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let queries = Cell::new(0);
        let result = scope.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 8 * native_queries() + 47 {
                    match change {
                        "objects" => {
                            fs::rename(
                                fixture.main.join(".git/objects"),
                                fixture.main.join(".git/old-objects"),
                            )
                            .unwrap();
                        }
                        "data" => {
                            fs::rename(
                                fixture.scratch.join("data"),
                                fixture.scratch.join("old-data"),
                            )
                            .unwrap();
                        }
                        "lock" => fs::set_permissions(
                            fixture.scratch.join("data/bindings/lock"),
                            fs::Permissions::from_mode(0o644),
                        )
                        .unwrap(),
                        "namespace" => fs::set_permissions(
                            fixture.scratch.join("data/bindings/worktrees"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap(),
                        _ => fs::write(fixture.main.join("unrelated"), b"unrelated").unwrap(),
                    }
                }
            },
        ));
        match change {
            "objects" => assert!(matches!(result, Err(ScopeError::Discovery(_)))),
            "unrelated" => {
                result.unwrap();
                assert_eq!(queries.get(), 16 * native_queries() + 58);
            }
            _ => assert!(
                matches!(result, Err(ScopeError::Lock(_))),
                "{change}: {result:?}"
            ),
        }
    }
}

#[test]
fn scope_frame_byte_mismatch_waits_for_the_complete_original_closing_set() {
    for change in ["objects", "lock", "namespace", "unrelated", "later-absence"] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let path = lock
            .worktrees()
            .outside()
            .canonical_path()
            .join(format!("{}.json", binding.worktree_key().as_str()));
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] = b'[';
        fs::write(path, bytes).unwrap();
        if change == "later-absence" {
            let Observation::Absent(absence) = scope.observations.last().unwrap() else {
                unreachable!();
            };
            let key = oclank_core::record::ContentHash::of(
                absence.directory().recorded_path().as_bytes(),
            );
            fs::write(
                lock.worktrees()
                    .outside()
                    .canonical_path()
                    .join(format!("{}.json", key.as_str())),
                b"appeared",
            )
            .unwrap();
        }
        let queries = Cell::new(0);
        let error = scope
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == 8 * native_queries() + 39 {
                        match change {
                            "objects" => {
                                fs::rename(
                                    fixture.main.join(".git/objects"),
                                    fixture.main.join(".git/old-objects"),
                                )
                                .unwrap();
                            }
                            "lock" => fs::set_permissions(
                                fixture.scratch.join("data/bindings/lock"),
                                fs::Permissions::from_mode(0o644),
                            )
                            .unwrap(),
                            "namespace" => fs::set_permissions(
                                fixture.scratch.join("data/bindings/worktrees"),
                                fs::Permissions::from_mode(0o755),
                            )
                            .unwrap(),
                            _ => fs::write(fixture.main.join("unrelated"), b"unrelated").unwrap(),
                        }
                    }
                },
            ))
            .unwrap_err();
        match change {
            "objects" => assert!(matches!(error, ScopeError::Discovery(_))),
            "unrelated" | "later-absence" => {
                assert!(matches!(
                    error,
                    ScopeError::Association(AssociationError::Snapshot(
                        ProtectedSnapshotError::Changed
                    ))
                ));
                assert_eq!(queries.get(), 16 * native_queries() + 57);
            }
            _ => assert!(matches!(error, ScopeError::Lock(_)), "{change}: {error:?}"),
        }
    }
}

#[test]
fn scope_frame_preserves_original_association_alias_attribution_after_later_observations() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let alias = fixture.scratch.join("association-alias");
    symlink(&fixture.main, &alias).unwrap();
    let original = DirectoryIdentity::open(&alias).unwrap();
    let mut scope = BindingScope::select_with(&lock, discovery, |lock, directory| {
        if directory.recorded_path() == binding.worktree() {
            super::super::StoredAssociation::open(lock, &original)
        } else {
            super::super::StoredAssociation::open(lock, directory)
        }
    })
    .unwrap();
    let queries = Cell::new(0);
    scope
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| queries.set(queries.get() + 1),
        ))
        .unwrap();
    assert_eq!(queries.get(), 18 * native_queries() + 58);
    let queries = Cell::new(0);
    let error = scope
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 9 * native_queries() + 39 {
                    fs::remove_file(&alias).unwrap();
                    fs::create_dir(&alias).unwrap();
                }
            },
        ))
        .unwrap_err();
    assert!(queries.get() > 9 * native_queries() + 47);
    assert!(matches!(
        error,
        ScopeError::Association(AssociationError::Identity(_))
    ));
}

#[test]
fn scope_frame_root_agreement_still_compares_real_held_objects_when_text_matches() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    fs::create_dir(fixture.scratch.join("foreign")).unwrap();
    let foreign = DirectoryIdentity::open(&fixture.scratch.join("foreign")).unwrap();
    for (replace_repository, same_text) in
        [(true, true), (false, true), (true, false), (false, false)]
    {
        let spoof = DirectoryIdentity {
            native: Arc::clone(if same_text {
                &foreign.native
            } else {
                &discovery.repository().native
            }),
            canonical: if same_text {
                discovery.repository().recorded_path().to_owned()
            } else {
                foreign.recorded_path().to_owned()
            },
        };
        let (repository, worktree) = if replace_repository {
            (&spoof, discovery.worktree().as_ref())
        } else {
            (discovery.repository().as_ref(), &spoof)
        };
        let queries = Cell::new(0);
        let entered = Cell::new(0);
        let result = graph::verify_roots_attributed_controlled(
            [
                discovery.repository().native.as_ref(),
                discovery.worktree().native.as_ref(),
                foreign.native.as_ref(),
            ],
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
            }),
            |checked| {
                entered.set(queries.get());
                lock.require_roots_within(repository, worktree, &checked)
            },
        );
        assert!(matches!(
            result,
            Err(graph::GraphFailure::Local(BindingLockError::WrongRoots))
        ));
        assert_eq!(
            queries.get() - entered.get(),
            if !same_text {
                0
            } else if replace_repository {
                2
            } else {
                4
            }
        );
    }
}

#[test]
fn scope_frame_keeps_the_original_body_and_global_closing_deadlines() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    for stop in [8 * native_queries() + 38, 16 * native_queries() + 58] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let error = scope
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert_eq!(error.to_string(), VerificationError::TimedOut.to_string());
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn scope_frame_preserves_the_first_native_marker_error_before_late_cancellation() {
    use crate::filesystem::identity::discovery::DiscoveryError;
    use crate::filesystem::identity::layout::LayoutError;
    use crate::filesystem::identity::marker::MarkerError;
    use crate::filesystem::identity::metadata::MetadataError;
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    fs::remove_file(fixture.main.join(".git/HEAD")).unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let error = scope
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 8 * native_queries() + 16 {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    assert!(
        matches!(error, ScopeError::Discovery(DiscoveryError::Marker(MarkerError::Ordinary(LayoutError::Metadata(MetadataError::Io(error))))) if error.kind()==std::io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 8 * native_queries() + 16);
    assert!(cancel.is_cancelled());
}
