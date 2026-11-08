use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn user_namespace(base: &OutsideDirectory) -> Result<Option<Arc<PrivateDirectory>>, PrivateError> {
    let root = private_root(base)?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            root.is_some(),
            "private frame cases require the supported native profile"
        );
    }
    Ok(root)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn inventory(leaf: &PrivateDirectory) -> (usize, usize) {
    let mut nodes = HashSet::new();
    let mut profiles = 0;
    let mut next = Some(leaf);
    while let Some(namespace) = next {
        profiles += 1;
        for root in namespace.outside.dependencies() {
            let mut anchor = Some(root);
            while let Some(directory) = anchor {
                nodes.insert(std::ptr::from_ref(directory));
                anchor = directory.original_anchor();
            }
        }
        next = namespace.parent.as_deref();
    }
    (nodes.len(), profiles)
}

fn census(leaf: &PrivateDirectory) -> Result<usize, PrivateError> {
    let queries = Cell::new(0);
    leaf.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| queries.set(queries.get() + 1),
    ))?;
    Ok(queries.get())
}

#[test]
fn private_frame_shares_only_original_allocations_with_linear_native_and_profile_queries() {
    for depth in [1, 4, 12] {
        let scratch = Scratch::created("private-frame-count");
        let base = outside_base(&scratch).unwrap();
        let Some(mut leaf) = user_namespace(&base).unwrap() else {
            return;
        };
        for _ in 1..depth {
            leaf = leaf.create_private_child(OsStr::new("d")).unwrap();
        }
        let (nodes, profiles) = inventory(&leaf);
        assert_eq!(nodes, depth + 3);
        assert_eq!(profiles, depth);
        for _ in 0..2 {
            let scope = OpenCountScope::start().unwrap();
            assert_eq!(
                census(&leaf).unwrap(),
                2 * native_queries() * nodes + 4 * profiles
            );
            assert_eq!(
                scope.finish().unwrap(),
                2 * u64::try_from(native_opens() * nodes).unwrap()
            );
        }
    }
}

#[test]
fn private_frame_preserves_each_query_control_and_preempted_zero_io() {
    let scratch = Scratch::created("private-frame-control");
    let base = outside_base(&scratch).unwrap();
    let Some(root) = user_namespace(&base).unwrap() else {
        return;
    };
    let leaf = root.create_private_child(OsStr::new("child")).unwrap();
    let total = census(&leaf).unwrap();
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let result = leaf.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ));
        assert!(matches!(
            result,
            Err(
                PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
                    VerificationError::Cancelled
                ))) | PrivateError::Protection(ProtectionError::Identity(
                    IdentityError::Verification(VerificationError::Cancelled)
                ))
            )
        ));
        assert_eq!(queries.get(), stop);
    }
    let scope = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        leaf.recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        leaf.recheck_controlled(VerificationControl::bounded(
            Instant::now(),
            &CancellationToken::new()
        ))
        .is_err()
    );
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn private_frame_closes_each_original_private_profile_and_root_alias() {
    for changed in [
        "data-alias",
        "repository-alias",
        "worktree-alias",
        "root-mode",
        "child-mode",
    ] {
        let scratch = Scratch::created("private-frame-closing");
        let base = outside_base(&scratch).unwrap();
        let Some(root) = user_namespace(&base).unwrap() else {
            return;
        };
        let leaf = root.create_private_child(OsStr::new("child")).unwrap();
        let (nodes, profiles) = inventory(&leaf);
        let cut = native_queries() * nodes + 2 * profiles;
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cut {
                match changed {
                    "root-mode" => fs::set_permissions(
                        root.outside.canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )
                    .unwrap(),
                    "child-mode" => fs::set_permissions(
                        leaf.outside.canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )
                    .unwrap(),
                    alias => {
                        fs::remove_file(scratch.join(alias)).unwrap();
                        fs::create_dir(scratch.join(alias)).unwrap();
                    }
                }
            }
        };
        let result = leaf.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &hook,
        ));
        match changed {
            "root-mode" | "child-mode" => assert!(matches!(
                result,
                Err(PrivateError::Protection(ProtectionError::InsecureAccess))
            )),
            _ => assert!(matches!(
                result,
                Err(PrivateError::Outside(OutsideError::Identity(
                    IdentityError::Changed
                )))
            )),
        }
        assert!(leaf.recheck().is_err());
    }
}

#[test]
fn private_frame_retains_distinct_aliases_even_when_their_root_objects_agree() {
    for shared in [false, true] {
        let scratch = Scratch::created("private-frame-equal-object");
        let mut base = outside_base(&scratch).unwrap();
        fs::remove_file(scratch.join("worktree-alias")).unwrap();
        symlink("repository", scratch.join("worktree-alias")).unwrap();
        base.worktree = if shared {
            Arc::clone(&base.repository)
        } else {
            DirectoryIdentity::open(&scratch.join("worktree-alias")).unwrap()
        };
        let Some(root) = user_namespace(&base).unwrap() else {
            return;
        };
        let (nodes, _) = inventory(&root);
        assert_eq!(nodes, if shared { 3 } else { 4 });
        let scope = OpenCountScope::start().unwrap();
        root.recheck().unwrap();
        assert_eq!(
            scope.finish().unwrap(),
            2 * u64::try_from(native_opens() * nodes).unwrap()
        );
        fs::remove_file(scratch.join("worktree-alias")).unwrap();
        fs::create_dir(scratch.join("worktree-alias")).unwrap();
        assert_eq!(root.recheck().is_ok(), shared);
    }
}

#[test]
fn private_profile_requires_the_exact_frame_selection_and_cannot_use_an_equal_reopen() {
    let scratch = Scratch::created("private-frame-membership");
    let base = outside_base(&scratch).unwrap();
    let Some(root) = user_namespace(&base).unwrap() else {
        return;
    };
    let other = NativeDirectory::open(root.outside.canonical_path()).unwrap();
    let result = graph::verify(&other, |checked| {
        root.user
            .check_directory_within(&root.outside.native, &checked)
    });
    assert!(matches!(
        result,
        Err(ProtectionError::Identity(IdentityError::Verification(
            VerificationError::MissingDependency
        )))
    ));
    let result = graph::verify(&root.outside.native, |checked| {
        root.outside.recheck_within(&checked)
    });
    assert!(matches!(
        result,
        Err(OutsideError::Identity(IdentityError::Verification(
            VerificationError::MissingDependency
        )))
    ));
}

#[test]
fn private_frame_keeps_deadlines_and_native_failure_before_later_cancellation() {
    for final_query in [false, true] {
        let scratch = Scratch::created("private-frame-deadline");
        let base = outside_base(&scratch).unwrap();
        let Some(root) = user_namespace(&base).unwrap() else {
            return;
        };
        let stop = if final_query {
            census(&root).unwrap()
        } else {
            1
        };
        let queries = Cell::new(0);
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            root.recheck_controlled(VerificationControl::with_query_hook(
                deadline,
                &CancellationToken::new(),
                &hook
            )),
            Err(PrivateError::Outside(OutsideError::Identity(
                IdentityError::Verification(VerificationError::TimedOut)
            )))
        ));
        assert_eq!(queries.get(), stop);
    }
    let scratch = Scratch::created("private-frame-native-first");
    let base = outside_base(&scratch).unwrap();
    let Some(root) = user_namespace(&base).unwrap() else {
        return;
    };
    fs::remove_file(scratch.join("repository-alias")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let result = root.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &|| {
            queries.set(queries.get() + 1);
            if queries.get() == 9 - native_queries() {
                cancel.cancel();
            }
        },
    ));
    assert!(
        matches!(result, Err(PrivateError::Outside(OutsideError::Identity(IdentityError::Io(error)))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
}

#[test]
fn private_file_profile_uses_one_complete_original_chain_per_fresh_call() {
    for depth in [1, 4, 12] {
        let scratch = Scratch::created("private-file-profile-count");
        let base = outside_base(&scratch).unwrap();
        let Some(mut parent) = user_namespace(&base).unwrap() else {
            return;
        };
        for _ in 1..depth {
            parent = parent.create_private_child(OsStr::new("d")).unwrap();
        }
        let file = private_file(&parent.outside.canonical_path().join("file")).unwrap();
        let (nodes, profiles) = inventory(&parent);
        for _ in 0..2 {
            let queries = Cell::new(0);
            let scope = OpenCountScope::start().unwrap();
            parent
                .check_file_controlled(
                    &file,
                    VerificationControl::with_query_hook(
                        deadline(),
                        &CancellationToken::new(),
                        &|| {
                            queries.set(queries.get() + 1);
                        },
                    ),
                )
                .unwrap();
            assert_eq!(
                queries.get(),
                2 * native_queries() * nodes + 4 * profiles + 2
            );
            assert_eq!(
                scope.finish().unwrap(),
                2 * u64::try_from(native_opens() * nodes).unwrap()
            );
        }
        let scope = OpenCountScope::start().unwrap();
        parent.check_file(&file).unwrap();
        assert_eq!(
            scope.finish().unwrap(),
            2 * u64::try_from(native_opens() * nodes).unwrap()
        );
    }
}

#[test]
fn private_file_profile_controls_every_native_query_and_closes_originals() {
    let scratch = Scratch::created("private-file-profile-control");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = user_namespace(&base).unwrap() else {
        return;
    };
    let path = parent.outside.canonical_path().join("file");
    let file = private_file(&path).unwrap();
    let (nodes, profiles) = inventory(&parent);
    let total = 2 * native_queries() * nodes + 4 * profiles + 2;
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        assert!(matches!(
            parent.check_file_controlled(
                &file,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(
                PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
                    VerificationError::Cancelled
                ))) | PrivateError::Protection(ProtectionError::Identity(
                    IdentityError::Verification(VerificationError::Cancelled)
                ))
            )
        ));
        assert_eq!(queries.get(), stop);
    }
    for changed in [
        "mode",
        "links",
        "parent",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        let scratch = Scratch::created("private-file-profile-closing");
        let base = outside_base(&scratch).unwrap();
        let Some(parent) = user_namespace(&base).unwrap() else {
            return;
        };
        let path = parent.outside.canonical_path().join("file");
        let file = private_file(&path).unwrap();
        let queries = Cell::new(0);
        let cut = native_queries() * nodes + 2 * profiles;
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cut + 1 {
                match changed {
                    "mode" => file
                        .set_permissions(fs::Permissions::from_mode(0o644))
                        .unwrap(),
                    "links" => fs::hard_link(&path, scratch.join("link")).unwrap(),
                    "parent" => fs::set_permissions(
                        parent.outside.canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )
                    .unwrap(),
                    alias => {
                        fs::remove_file(scratch.join(alias)).unwrap();
                        fs::create_dir(scratch.join(alias)).unwrap();
                    }
                }
            }
        };
        assert!(
            parent
                .check_file_controlled(
                    &file,
                    VerificationControl::with_query_hook(
                        deadline(),
                        &CancellationToken::new(),
                        &hook
                    )
                )
                .is_err(),
            "{changed}"
        );
    }
}

#[test]
fn private_file_profile_keeps_deadlines_at_both_file_queries_and_final_closing() {
    let scratch = Scratch::created("private-file-profile-deadline");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = user_namespace(&base).unwrap() else {
        return;
    };
    let file = private_file(&parent.outside.canonical_path().join("file")).unwrap();
    let (nodes, profiles) = inventory(&parent);
    let opening = native_queries() * nodes + 2 * profiles;
    let total = 2 * native_queries() * nodes + 4 * profiles + 2;
    for stop in [1, opening + 1, opening + 2, total] {
        let queries = Cell::new(0);
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            parent.check_file_controlled(
                &file,
                VerificationControl::with_query_hook(deadline, &CancellationToken::new(), &hook)
            ),
            Err(
                PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
                    VerificationError::TimedOut
                ))) | PrivateError::Protection(ProtectionError::Identity(
                    IdentityError::Verification(VerificationError::TimedOut)
                ))
            )
        ));
        assert_eq!(queries.get(), stop);
    }
    let scope = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        parent
            .check_file_controlled(&file, VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        parent
            .check_file_controlled(
                &file,
                VerificationControl::bounded(Instant::now(), &CancellationToken::new())
            )
            .is_err()
    );
    assert_eq!(scope.finish().unwrap(), 0);
}
