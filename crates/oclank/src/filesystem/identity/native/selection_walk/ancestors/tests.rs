use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::Selection;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn owner(fixture: &Scratch, depth: usize) -> Result<OutsideDirectory, OutsideError> {
    for name in ["r", "w", "data"] {
        fs::create_dir(fixture.join(name)).map_err(IdentityError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(IdentityError::from)?;
    }
    let r = DirectoryIdentity::open(&fixture.join("r-alias"))?;
    let w = DirectoryIdentity::open(&fixture.join("w-alias"))?;
    let mut owner = OutsideDirectory::open_existing(&fixture.join("data-alias"), &r, &w)?;
    for _ in 0..depth {
        owner = owner.create_private_child(std::ffi::OsStr::new("d"))?;
    }
    Ok(owner)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn inventory(plan: &OutsideAncestorPlan<'_>) -> usize {
    let mut members = HashSet::new();
    for root in plan
        .owner
        .dependencies()
        .into_iter()
        .chain(std::iter::once(plan.root.as_ref()))
        .chain(plan.directories.iter().map(AsRef::as_ref))
    {
        let mut next = Some(root);
        while let Some(directory) = next {
            members.insert(std::ptr::from_ref(directory));
            next = directory.original_anchor();
        }
    }
    members.len()
}

const fn verification_failure(error: &OutsideError) -> Option<VerificationError> {
    match error {
        OutsideError::Identity(IdentityError::Verification(error)) => Some(*error),
        _ => None,
    }
}

#[test]
fn retained_ancestor_plan_constructs_once_with_original_parent_arcs_and_linear_budget() {
    for depth in [0, 3, 9] {
        let fixture = Scratch::created("retained-ancestor-plan-count");
        let owner = owner(&fixture, depth).unwrap();
        let counter = OpenCountScope::start().unwrap();
        let plan = OutsideAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
        let construction = counter.finish_counts().unwrap();
        let a = plan.directories.len();
        let e = a - 1;
        let n = inventory(&plan);
        assert_eq!(n, a + 3);
        let entry = 2 * native_opens() * (depth + 3);
        let cut = 2 * native_opens() * n + 2 * e;
        assert_eq!(
            construction.directories,
            u64::try_from(
                entry
                    + cut
                    + (2 * native_opens() + 2) * (e - depth)
                    + (3 * native_opens() + 1) * depth
                    + 2
            )
            .unwrap()
        );
        assert!(construction.directories <= u64::try_from(entry + cut + 8 * a + 8).unwrap());
        let expected = owner
            .canonical_path()
            .ancestors()
            .map(Path::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            plan.directories
                .iter()
                .map(|d| d.canonical_path())
                .collect::<Vec<_>>(),
            expected
        );
        let mut original = owner.native_selection();
        for selected in &plan.directories {
            assert!(Arc::ptr_eq(selected, original));
            let Selection::Child { parent, .. } = &original.selection else {
                break;
            };
            original = parent;
        }
        assert!(!Arc::ptr_eq(plan.directories.last().unwrap(), &plan.root));
        let counter = OpenCountScope::start().unwrap();
        plan.verify(VerificationControl::unbounded()).unwrap();
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            u64::try_from(cut).unwrap()
        );
        let other = OutsideAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
        assert!(!Arc::ptr_eq(&plan.root, &other.root));
    }
}

#[test]
fn retained_ancestor_plan_checks_entire_union_around_each_child_before_parent_sync() {
    let fixture = Scratch::created("retained-ancestor-plan-sync");
    let owner = owner(&fixture, 1).unwrap();
    let plan = OutsideAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
    let a = plan.directories.len();
    let cut = 2 * native_opens() * inventory(&plan) + 2 * (a - 1);
    let mut visited = Vec::new();
    let counter = OpenCountScope::start().unwrap();
    plan.sync_with(VerificationControl::unbounded(), |directory| {
        visited.push(directory.canonical_path().to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        visited,
        owner
            .canonical_path()
            .ancestors()
            .map(Path::to_owned)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        counter.finish_counts().unwrap().directories,
        u64::try_from((2 * a + 1) * cut).unwrap()
    );
    for _ in 0..2 {
        let counter = OpenCountScope::start().unwrap();
        plan.sync_all(VerificationControl::unbounded()).unwrap();
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            u64::try_from((2 * a + 1) * cut + a).unwrap()
        );
    }
    fs::remove_file(fixture.join("r-alias")).unwrap();
    fs::create_dir(fixture.join("r-alias")).unwrap();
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

#[test]
fn retained_ancestor_plan_construction_controls_every_query_and_releases_no_failed_plan() {
    let fixture = Scratch::created("retained-ancestor-plan-build-control");
    let owner = owner(&fixture, 1).unwrap();
    let total = Cell::new(0);
    let plan = OutsideAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            total.set(total.get() + 1);
        }),
    )
    .unwrap();
    assert_eq!(
        total.get(),
        2 * native_queries() * 4
            + (6 + 2 * usize::from(fixture_metadata_enabled()))
            + (3 * native_queries() + 4)
            + (2 * native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled()))
                * (plan.directories.len() - 2)
            + 2
            + 2 * native_queries() * inventory(&plan)
            + 8 * (plan.directories.len() - 1)
            + 4
    );
    for stop in 1..=total.get() {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = OutsideAncestorPlan::collect(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            }),
        );
        let Err(error) = result else {
            panic!("query {stop} released a plan")
        };
        assert_eq!(
            verification_failure(&error),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let counter = OpenCountScope::start().unwrap();
    assert!(
        OutsideAncestorPlan::collect(&owner, VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn retained_ancestor_plan_sync_controls_both_complete_cuts_and_actual_local_io() {
    let fixture = Scratch::created("retained-ancestor-plan-sync-control");
    let owner = owner(&fixture, 0).unwrap();
    let plan = OutsideAncestorPlan::collect(&owner, VerificationControl::unbounded()).unwrap();
    let q = 2 * native_queries() * inventory(&plan) + 8 * (plan.directories.len() - 1) + 4;
    let total = Cell::new(0);
    plan.sync_all(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| {
            total.set(total.get() + 1);
        },
    ))
    .unwrap();
    assert_eq!(
        total.get(),
        (2 * plan.directories.len() + 1) * q + 4 * plan.directories.len()
    );
    for stop in 1..=2 * q + 4 {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = plan.sync_all(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            },
        ));
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let calls = Cell::new(0);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        plan.sync_with(VerificationControl::bounded(deadline(), &cancel), |_| {
            calls.set(calls.get() + 1);
            Ok(())
        })
        .is_err()
    );
    assert_eq!(calls.get(), 0);
}

#[test]
fn retained_ancestor_plan_closes_original_owner_after_pending_steps_and_keeps_deadlines() {
    for name in ["r-alias", "w-alias", "data-alias"] {
        let fixture = Scratch::created("retained-ancestor-plan-owner-close");
        let owner = owner(&fixture, 1).unwrap();
        let queries = Cell::new(0);
        let changed = Cell::new(false);
        // Both the original child and data selection have departed before this later step.
        let mutation_query = 2 * native_queries() * 4
            + (6 + 2 * usize::from(fixture_metadata_enabled()))
            + (3 * native_queries() + 4)
            + (2 * native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled()))
            + 1;
        let result = OutsideAncestorPlan::collect(
            &owner,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == mutation_query {
                    fs::remove_file(fixture.join(name)).unwrap();
                    fs::create_dir(fixture.join(name)).unwrap();
                    changed.set(true);
                }
            }),
        );
        assert!(changed.get(), "{name}");
        assert!(queries.get() > mutation_query, "{name}");
        assert!(result.is_err(), "{name}");
    }
    let fixture = Scratch::created("retained-ancestor-plan-deadline");
    let owner = owner(&fixture, 0).unwrap();
    let queries = Cell::new(0);
    let plan = OutsideAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            queries.set(queries.get() + 1);
        }),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(1);
    let seen = Cell::new(0);
    let result = OutsideAncestorPlan::collect(
        &owner,
        VerificationControl::with_query_hook(end, &CancellationToken::new(), &|| {
            seen.set(seen.get() + 1);
            if seen.get() == queries.get() {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
        }),
    );
    let Err(error) = result else {
        panic!("expired construction released a plan")
    };
    assert_eq!(
        verification_failure(&error),
        Some(VerificationError::TimedOut)
    );
    assert_eq!(seen.get(), queries.get());
    let total = Cell::new(0);
    plan.sync_all(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| {
            total.set(total.get() + 1);
        },
    ))
    .unwrap();
    let end = Instant::now() + Duration::from_secs(1);
    let seen = Cell::new(0);
    let result = plan.sync_all(VerificationControl::with_query_hook(
        end,
        &CancellationToken::new(),
        &|| {
            seen.set(seen.get() + 1);
            if seen.get() == total.get() {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
        },
    ));
    assert_eq!(
        verification_failure(&result.unwrap_err()),
        Some(VerificationError::TimedOut)
    );
    assert_eq!(seen.get(), total.get());
}
