use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use crate::filesystem::identity::outside::{OutsideDirectory, OutsideError};
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::filesystem::identity::{DirectoryIdentity, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn owner(fixture: &Scratch, depth: usize) -> Arc<PrivateDirectory> {
    for name in ["r", "w", "data"] {
        fs::create_dir(fixture.join(name)).unwrap();
        symlink(name, fixture.join(format!("{name}-alias"))).unwrap();
    }
    let r = DirectoryIdentity::open(&fixture.join("r-alias")).unwrap();
    let w = DirectoryIdentity::open(&fixture.join("w-alias")).unwrap();
    let base = OutsideDirectory::open_existing(&fixture.join("data-alias"), &r, &w).unwrap();
    let mut owner =
        PrivateDirectory::create(&base, OsStr::new("private"), InvocationUser::capture()).unwrap();
    for _ in 1..depth {
        owner = owner.create_private_child(OsStr::new("d")).unwrap();
    }
    owner
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn cut(plan: &PrivateAncestorPlan<'_>, profiles: usize) -> (usize, usize) {
    let mut nodes = HashSet::new();
    for root in plan.plan.dependencies() {
        let mut next = Some(root);
        while let Some(node) = next {
            nodes.insert(std::ptr::from_ref(node));
            next = node.original_anchor();
        }
    }
    let n = nodes.len();
    let e = plan.plan.directories.len() - 1;
    assert_eq!(n, plan.plan.directories.len() + 3);
    (
        2 * native_opens() * n + 2 * e,
        2 * native_queries() * n + 8 * e + 4 + 4 * profiles,
    )
}

fn is_cancelled(error: &PrivateError) -> bool {
    matches!(
        error,
        PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
            VerificationError::Cancelled
        ))) | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(
            VerificationError::Cancelled
        )))
    )
}

#[test]
fn private_ancestor_plan_counts_one_combined_union_and_original_profile_at_every_sync() {
    for depth in [1, 3, 8] {
        let scratch = Scratch::created("private-ancestor-count");
        let owner = owner(&scratch, depth);
        let count = OpenCountScope::start().unwrap();
        let plan = PrivateAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
        let construction = count.finish_counts().unwrap();
        assert!(std::ptr::eq(plan.owner, owner.as_ref()));
        let a = plan.plan.directories.len();
        let (opens, queries) = cut(&plan, depth);
        let entry = 2 * native_opens() * (depth + 3);
        assert_eq!(
            construction.directories,
            u64::try_from(
                entry
                    + opens
                    + (2 * native_opens() + 2) * (a - 1 - depth)
                    + (3 * native_opens() + 1) * depth
                    + 2
            )
            .unwrap()
        );
        assert!(construction.directories <= u64::try_from(entry + opens + 8 * a + 8).unwrap());
        let seen = Cell::new(0);
        let count = OpenCountScope::start().unwrap();
        plan.sync_all(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| seen.set(seen.get() + 1),
        ))
        .unwrap();
        assert_eq!(seen.get(), (2 * a + 1) * queries + 4 * a);
        assert_eq!(
            count.finish_counts().unwrap().directories,
            u64::try_from((2 * a + 1) * opens + a).unwrap()
        );
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.sync_ancestors().unwrap();
            assert_eq!(
                count.finish_counts().unwrap().directories,
                construction.directories + u64::try_from((2 * a + 1) * opens + a).unwrap()
            );
        }
        fs::set_permissions(
            owner.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let calls = Cell::new(0);
        assert!(
            plan.sync_with(VerificationControl::unbounded(), |_| {
                calls.set(calls.get() + 1);
                Ok(())
            })
            .is_err()
        );
        assert_eq!(calls.get(), 0);
    }
}

#[test]
fn private_ancestor_plan_refuses_each_original_profile_after_any_effect_before_next_sync() {
    for profile in ["data/private", "data/private/d"] {
        let scratch = Scratch::created("private-ancestor-effect-profile");
        let owner = owner(&scratch, 2);
        let ancestors = owner.outside().canonical_path().ancestors().count();
        for stop in 1..=ancestors {
            let plan =
                PrivateAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
            assert_eq!(plan.plan.directories.len(), ancestors);
            let calls = Cell::new(0);
            let mut visited = Vec::new();
            let result = plan.sync_with(VerificationControl::unbounded(), |directory| {
                sync_directory_controlled(directory.directory(), VerificationControl::unbounded())?;
                visited.push(directory.canonical_path().to_owned());
                calls.set(calls.get() + 1);
                if calls.get() == stop {
                    fs::set_permissions(scratch.join(profile), fs::Permissions::from_mode(0o755))?;
                }
                Ok(())
            });
            assert!(matches!(
                result,
                Err(PrivateError::Protection(ProtectionError::InsecureAccess))
            ));
            assert_eq!(calls.get(), stop);
            assert_eq!(
                visited,
                owner
                    .outside()
                    .canonical_path()
                    .ancestors()
                    .take(stop)
                    .map(std::path::Path::to_owned)
                    .collect::<Vec<_>>()
            );
            fs::set_permissions(scratch.join(profile), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
}

#[test]
fn private_ancestor_plan_preserves_native_failure_before_changed_profile_and_cancellation() {
    let scratch = Scratch::created("private-ancestor-native-first");
    let owner = owner(&scratch, 1);
    let plan = PrivateAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
    let cancel = CancellationToken::new();
    let calls = Cell::new(0);
    let result = plan.sync_with(VerificationControl::bounded(deadline(), &cancel), |_| {
        calls.set(calls.get() + 1);
        fs::set_permissions(
            scratch.join("data/private"),
            fs::Permissions::from_mode(0o755),
        )?;
        cancel.cancel();
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into())
    });
    assert!(
        matches!(result, Err(PrivateError::Outside(OutsideError::Identity(IdentityError::Io(error)))) if error.kind()==std::io::ErrorKind::PermissionDenied)
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn private_ancestor_plan_controls_construction_and_actual_sync_without_releasing_failed_work() {
    let scratch = Scratch::created("private-ancestor-controls");
    let owner = owner(&scratch, 1);
    let total = Cell::new(0);
    let plan = PrivateAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            total.set(total.get() + 1);
        }),
    )
    .unwrap();
    let a = plan.plan.directories.len();
    let (_, q) = cut(&plan, 1);
    assert_eq!(
        total.get(),
        2 * native_queries() * 4
            + 4
            + (6 + 2 * usize::from(fixture_metadata_enabled()))
            + (3 * native_queries() + 4)
            + (2 * native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled())) * (a - 2)
            + 2
            + q
    );
    for (construction, stops) in [(true, total.get()), (false, 2 * q + 4)] {
        for stop in 1..=stops {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
            let error = if construction {
                match PrivateAncestorPlan::collect(&owner, control) {
                    Err(error) => error,
                    Ok(_) => panic!("cancelled collection released a plan"),
                }
            } else {
                plan.sync_all(control).unwrap_err()
            };
            assert!(
                is_cancelled(&error),
                "construction={construction}, query={stop}: {error}"
            );
            assert_eq!(queries.get(), stop);
        }
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(
        PrivateAncestorPlan::collect(&owner, VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        plan.sync_all(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn private_ancestor_plan_rejects_foreign_owner_before_io_and_closes_pending_profiles() {
    let scratch = Scratch::created("private-ancestor-foreign");
    let owner = owner(&scratch, 2);
    let plan = PrivateAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
    let parent = plan.plan.directories[2].canonical_path();
    let r = DirectoryIdentity::open(&scratch.join("r-alias")).unwrap();
    let w = DirectoryIdentity::open(&scratch.join("w-alias")).unwrap();
    let base = OutsideDirectory::open_existing(parent, &r, &w).unwrap();
    let equivalent =
        PrivateDirectory::open(&base, OsStr::new("private"), InvocationUser::capture())
            .unwrap()
            .open_child(OsStr::new("d"))
            .unwrap();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        equivalent.verify_ancestors(&plan.plan, VerificationControl::unbounded()),
        Err(PrivateError::Outside(OutsideError::Identity(
            IdentityError::Verification(VerificationError::MissingDependency)
        )))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    let fired = Cell::new(false);
    let queries = Cell::new(0);
    let result = PrivateAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            queries.set(queries.get() + 1);
            if queries.get()
                == 2 * native_queries() * 5
                    + 8
                    + (6 + 2 * usize::from(fixture_metadata_enabled()))
                    + (3 * native_queries() + 4) * 2
                    + (2 * native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled()))
                    + 1
            {
                fs::set_permissions(
                    scratch.join("data/private"),
                    fs::Permissions::from_mode(0o755),
                )
                .unwrap();
                fired.set(true);
            }
        }),
    );
    assert!(fired.get());
    assert!(matches!(
        result,
        Err(PrivateError::Protection(ProtectionError::InsecureAccess))
    ));
}

#[test]
fn private_ancestor_plan_keeps_original_deadlines_through_final_construction_and_sync() {
    let scratch = Scratch::created("private-ancestor-deadline");
    let owner = owner(&scratch, 1);
    let construction = Cell::new(0);
    let plan = PrivateAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            construction.set(construction.get() + 1);
        }),
    )
    .unwrap();
    let (_, q) = cut(&plan, 1);
    let sync = (2 * plan.plan.directories.len() + 1) * q + 4 * plan.plan.directories.len();
    for (collect, stop) in [(true, construction.get()), (false, sync)] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
        };
        let control = VerificationControl::with_query_hook(end, &cancel, &hook);
        let error = if collect {
            match PrivateAncestorPlan::collect(&owner, control) {
                Err(error) => error,
                Ok(_) => panic!("expired collection released a plan"),
            }
        } else {
            plan.sync_all(control).unwrap_err()
        };
        assert!(matches!(
            error,
            PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
                VerificationError::TimedOut
            ))) | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(
                VerificationError::TimedOut
            )))
        ));
        assert_eq!(queries.get(), stop);
    }
}
