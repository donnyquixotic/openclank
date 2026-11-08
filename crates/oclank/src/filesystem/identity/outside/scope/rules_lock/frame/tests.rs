use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::{
    BindingScope,
    tests::{Fixture, store},
};
use crate::filesystem::identity::protection::InvocationUser;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> Result<Option<Fixture>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "rules frame requires the native private profile"
        );
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn rules_frame_checks_both_original_private_contexts_in_one_complete_scope_graph() {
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
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        for _ in 0..2 {
            let queries = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            rules
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| queries.set(queries.get() + 1),
                ))
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                2 * u64::try_from(native_opens() * (depth + 9)).unwrap()
            );
            assert_eq!(count.entries, 7);
            assert_eq!(
                queries.get(),
                18 * native_queries() + 69 + (2 * native_queries() + 2) * depth
            );
        }
    }
}

#[test]
fn rules_frame_cancels_every_actual_query_and_preempts_without_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    for stop in 1..=18 * native_queries() + 69 {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let error = rules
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
        rules
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
            .to_string(),
        VerificationError::Cancelled.to_string()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn rules_frame_closes_scope_and_rules_owners_after_the_final_named_file_check() {
    for change in [
        "objects",
        "binding-lock",
        "binding-namespace",
        "rules-namespace",
        "rules-name",
        "unrelated",
    ] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let queries = Cell::new(0);
        let result = rules.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 9 * native_queries() + 56 {
                    match change {
                        "objects" => {
                            fs::rename(
                                fixture.main.join(".git/objects"),
                                fixture.main.join(".git/old-objects"),
                            )
                            .unwrap();
                        }
                        "binding-lock" => fs::set_permissions(
                            fixture.scratch.join("data/bindings/lock"),
                            fs::Permissions::from_mode(0o644),
                        )
                        .unwrap(),
                        "binding-namespace" => fs::set_permissions(
                            fixture.scratch.join("data/bindings/worktrees"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap(),
                        "rules-namespace" => fs::set_permissions(
                            fixture.scratch.join("data/rules"),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap(),
                        "rules-name" => {
                            fs::rename(
                                fixture.scratch.join("data/rules"),
                                fixture.scratch.join("data/old-rules"),
                            )
                            .unwrap();
                        }
                        _ => fs::write(fixture.main.join("unrelated"), b"unrelated").unwrap(),
                    }
                }
            },
        ));
        match change {
            "objects" => assert!(matches!(
                result,
                Err(RulesLockError::Scope(ScopeError::Discovery(_)))
            )),
            "binding-lock" | "binding-namespace" => assert!(matches!(
                result,
                Err(RulesLockError::Scope(ScopeError::Lock(_)))
            )),
            "rules-namespace" | "rules-name" => assert!(
                matches!(result, Err(RulesLockError::Directory(_))),
                "{change}: {result:?}"
            ),
            _ => {
                result.unwrap();
                assert_eq!(queries.get(), 18 * native_queries() + 69);
            }
        }
    }
}

#[test]
fn rules_frame_scope_mismatch_waits_for_every_closing_and_skips_later_file_io() {
    for change in [
        "objects",
        "binding-lock",
        "rules-namespace",
        "later-rule-file",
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
        let path = lock
            .worktrees()
            .outside()
            .canonical_path()
            .join(format!("{}.json", binding.worktree_key().as_str()));
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] = b'[';
        fs::write(path, bytes).unwrap();
        if change == "later-rule-file" {
            fs::remove_file(
                fixture
                    .scratch
                    .join("data/rules")
                    .join(format!("{}.lock", binding.repository_key().as_str())),
            )
            .unwrap();
        }
        let queries = Cell::new(0);
        let error = rules
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == 9 * native_queries() + 41 {
                        match change {
                            "objects" => {
                                fs::rename(
                                    fixture.main.join(".git/objects"),
                                    fixture.main.join(".git/old-objects"),
                                )
                                .unwrap();
                            }
                            "binding-lock" => fs::set_permissions(
                                fixture.scratch.join("data/bindings/lock"),
                                fs::Permissions::from_mode(0o644),
                            )
                            .unwrap(),
                            "rules-namespace" => fs::set_permissions(
                                fixture.scratch.join("data/rules"),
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
            "objects" => assert!(matches!(
                error,
                RulesLockError::Scope(ScopeError::Discovery(_))
            )),
            "binding-lock" => assert!(matches!(error, RulesLockError::Scope(ScopeError::Lock(_)))),
            "rules-namespace" => assert!(matches!(error, RulesLockError::Directory(_))),
            _ => {
                assert!(matches!(
                    error,
                    RulesLockError::Scope(ScopeError::Association(AssociationError::Snapshot(
                        ProtectedSnapshotError::Changed
                    )))
                ));
                assert_eq!(queries.get(), 18 * native_queries() + 61);
            }
        }
    }
}

#[test]
fn rules_frame_preserves_native_scope_and_file_failures_before_late_cancellation() {
    use crate::filesystem::identity::discovery::DiscoveryError;
    use crate::filesystem::identity::layout::LayoutError;
    use crate::filesystem::identity::marker::MarkerError;
    use crate::filesystem::identity::metadata::MetadataError;
    for scope_marker in [true, false] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let path = if scope_marker {
            fixture.main.join(".git/HEAD")
        } else {
            fixture
                .scratch
                .join("data/rules")
                .join(format!("{}.lock", binding.repository_key().as_str()))
        };
        fs::remove_file(path).unwrap();
        let stop = if scope_marker {
            9 * native_queries() + 18
        } else {
            9 * native_queries() + 50
        };
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let error = rules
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
        if scope_marker {
            assert!(
                matches!(error,RulesLockError::Scope(ScopeError::Discovery(DiscoveryError::Marker(MarkerError::Ordinary(LayoutError::Metadata(MetadataError::Io(error))))))if error.kind()==std::io::ErrorKind::NotFound)
            );
        } else {
            assert!(matches!(
                error,
                RulesLockError::File(PrivateFileError::Changed)
            ));
        }
        assert_eq!(queries.get(), stop);
        assert!(cancel.is_cancelled());
    }
}

#[test]
fn rules_frame_requires_the_exact_private_parent_and_controls_before_role_checks() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let fresh = PrivateDirectory::open(lock.data(), OsStr::new("rules"), InvocationUser::capture())
        .unwrap();
    let original = std::mem::replace(&mut rules.directory, fresh);
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        rules.recheck(),
        Err(RulesLockError::File(PrivateFileError::Changed))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        rules
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
            .to_string(),
        VerificationError::Cancelled.to_string()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    rules.directory = original;
    rules.recheck().unwrap();
}

#[test]
fn rules_frame_keeps_the_original_body_and_entire_closing_deadlines() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    for stop in [9 * native_queries() + 40, 18 * native_queries() + 69] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let error = rules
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
