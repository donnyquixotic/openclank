use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::context::tests::{Fixture, deadline, observed};
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::time::Duration;

pub(in crate::filesystem::identity::context) struct Inventory {
    nodes: usize,
    edges: usize,
    profiles: usize,
    physical: usize,
    segments: usize,
}

impl Inventory {
    pub(in crate::filesystem::identity::context) fn queries(&self) -> usize {
        2 * native_queries() * self.nodes
            + 16 * self.profiles
            + 10 * self.physical
            + 8 * self.segments
            + 4
    }

    fn first_facts(&self) -> usize {
        native_queries() * self.nodes
            + 8 * self.profiles
            + 5 * self.physical
            + 4 * self.segments
            + 2
    }

    fn bound(&self) -> u64 {
        u64::try_from(8 * (self.nodes + self.edges + self.profiles + self.segments) + 32).unwrap()
    }
}

pub(in crate::filesystem::identity::context) fn inventory(
    owner: &super::super::ContextObservation,
) -> Inventory {
    let namespace: HashSet<_> = owner
        .ancestors
        .native_roots()
        .map(std::ptr::from_ref)
        .collect();
    let ambient: HashSet<_> = owner
        .ancestors
        .native_roots()
        .filter(|node| node.input_path().is_some())
        .map(std::ptr::from_ref)
        .collect();
    assert!(owner.origins.worktree().native.input_path().is_some());
    let segments = ambient.len() - 1;
    let physical = namespace.len() - segments - 1;
    let roots = [
        owner.origins.repository().native.as_ref(),
        owner.origins.worktree().native.as_ref(),
        owner.origins.data().as_ref(),
        owner.namespace_root.as_ref(),
    ];
    let mut nodes = HashSet::new();
    let mut selection_edges = 0;
    for root in roots.into_iter().chain(owner.ancestors.native_roots()) {
        let mut next = Some(root);
        while let Some(node) = next {
            if !nodes.insert(std::ptr::from_ref(node)) {
                break;
            }
            next = node.original_anchor();
            selection_edges += usize::from(next.is_some());
        }
    }
    Inventory {
        nodes: nodes.len(),
        edges: selection_edges + physical,
        profiles: namespace.len() + 2,
        physical,
        segments,
    }
}

fn observation(worktree: &str) -> Option<(Fixture, super::super::ContextObservation)> {
    let fixture = Fixture::new("repo", worktree).unwrap();
    let origins = fixture.origins(std::path::Path::new("data")).unwrap()?;
    let super::super::RootContext::NotExcluded(owner) = observed(origins).unwrap()? else {
        panic!("ordinary fixture excluded");
    };
    Some((fixture, owner))
}

#[test]
fn root_owner_frame_complete_native_opens_are_affine_and_fresh_at_increasing_depths() {
    for depth in [4, 8, 16, 32] {
        let worktree = format!("branch/{}", vec!["d"; depth].join("/"));
        let setup = OpenCountScope::start().unwrap();
        let Some((_fixture, owner)) = observation(&worktree) else {
            setup.finish().unwrap();
            return;
        };
        let setup_opens = setup.finish().unwrap();
        let inventory = inventory(&owner);
        assert!(inventory.nodes >= depth);
        let mut previous = None;
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner
                .recheck(deadline(), &CancellationToken::new())
                .unwrap();
            let opens = count.finish().unwrap();
            assert!(opens <= inventory.bound());
            assert!(setup_opens > opens);
            if let Some(previous) = previous {
                assert_eq!(opens, previous);
            }
            previous = Some(opens);
        }
    }
}

#[test]
fn root_owner_frame_closing_rechecks_each_original_role_after_namespace_opening_facts() {
    for name in ["repo", "branch", "data"] {
        let Some((fixture, owner)) = observation("branch") else {
            return;
        };
        let inventory = inventory(&owner);
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == inventory.first_facts() {
                fs::rename(fixture.scratch.join(name), fixture.scratch.join("retired")).unwrap();
                fs::create_dir(fixture.scratch.join(name)).unwrap();
            }
        };
        let operation_deadline = deadline();
        assert!(
            recheck(
                &owner.origins,
                &owner.namespace_root,
                &owner.ancestors,
                operation_deadline,
                &cancel,
                VerificationControl::with_query_hook(operation_deadline, &cancel, &hook)
            )
            .is_err(),
            "{name}"
        );
        assert!(queries.get() > inventory.first_facts());
        assert!(
            owner
                .recheck(deadline(), &CancellationToken::new())
                .is_err()
        );
        fs::remove_dir(fixture.scratch.join(name)).unwrap();
        fs::rename(fixture.scratch.join("retired"), fixture.scratch.join(name)).unwrap();
        fs::write(
            fixture.scratch.join(name).join("unrelated"),
            b"generic directory contents may change",
        )
        .unwrap();
        owner
            .recheck(deadline(), &CancellationToken::new())
            .unwrap();
    }
}

#[test]
fn root_owner_frame_requires_exact_origin_and_namespace_allocations() {
    let Some((_fixture, owner)) = observation("branch") else {
        return;
    };
    let origins = [
        owner.origins.repository().native.as_ref(),
        owner.origins.worktree().native.as_ref(),
        owner.origins.data().as_ref(),
    ];
    for index in 0..3 {
        let other = NativeDirectory::open(origins[index].canonical_path()).unwrap();
        let mut foreign = origins;
        foreign[index] = &other;
        let result =
            graph::verify_roots_controlled(origins, VerificationControl::unbounded(), |checked| {
                require_origins(&checked, foreign)
            });
        assert!(matches!(
            result,
            Err(ContextError::Identity(IdentityError::Verification(
                VerificationError::MissingDependency
            )))
        ));
    }
    let other = NativeDirectory::open(owner.namespace_root.canonical_path()).unwrap();
    for (root, roots) in [
        (
            other.as_ref(),
            owner.ancestors.native_roots().collect::<Vec<_>>(),
        ),
        (
            owner.namespace_root.as_ref(),
            vec![owner.namespace_root.as_ref()],
        ),
    ] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || queries.set(queries.get() + 1);
        let result = graph::verify_roots_controlled(
            roots,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            |checked| {
                let before = queries.get();
                let result = require_namespace_root(&checked, root, &owner.ancestors);
                assert_eq!(queries.get(), before);
                result
            },
        );
        assert!(matches!(
            result,
            Err(ContextError::Identity(IdentityError::Verification(
                VerificationError::MissingDependency
            )))
        ));
    }
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let roots = owner.ancestors.native_roots();
    let result = graph::verify_roots_controlled(
        roots,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| {
            let before = queries.get();
            let result = require_namespace_root(
                &checked,
                &owner.origins.worktree().native,
                &owner.ancestors,
            );
            assert!(matches!(result, Err(ContextError::Changed)));
            assert_eq!(queries.get() - before, 2);
            result
        },
    );
    assert!(matches!(result, Err(ContextError::Changed)));
}

#[test]
fn root_owner_frame_original_deadline_applies_to_opening_and_last_closing_query() {
    let Some((_fixture, owner)) = observation("branch") else {
        return;
    };
    let inventory = inventory(&owner);
    for stop in [1, inventory.queries()] {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            recheck(
                &owner.origins,
                &owner.namespace_root,
                &owner.ancestors,
                deadline,
                &cancel,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(ContextError::TimedOut)
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn root_owner_frame_keeps_original_native_error_before_later_cancellation() {
    let Some((fixture, owner)) = observation("branch") else {
        return;
    };
    fs::rename(
        fixture.scratch.join("repo"),
        fixture.scratch.join("retired"),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 9 - native_queries() {
            cancel.cancel();
        }
    };
    let deadline = deadline();
    let count = OpenCountScope::start().unwrap();
    let result = recheck(
        &owner.origins,
        &owner.namespace_root,
        &owner.ancestors,
        deadline,
        &cancel,
        VerificationControl::with_query_hook(deadline, &cancel, &hook),
    );
    assert!(
        matches!(result, Err(ContextError::Identity(IdentityError::Io(error))) if error.kind() == std::io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 9 - native_queries());
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(native_opens() / 2).unwrap()
    );
}
