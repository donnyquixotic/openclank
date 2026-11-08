use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::mount_ancestors::namespace::tests::{
    cross_mount, deadline, observed,
};
use crate::filesystem::identity::mount_ancestors::tests::observed as mount_observed;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use tokio_util::sync::CancellationToken;

fn inventory(owner: &NamespaceAncestors) -> (u64, u64, u64) {
    let segments = u64::try_from(owner.segments.len()).unwrap();
    let ancestors = u64::try_from(owner.directories().count()).unwrap();
    let roots: HashSet<_> = owner
        .segments
        .iter()
        .flat_map(mount_checks::roots)
        .map(std::ptr::from_ref)
        .collect();
    assert_eq!(u64::try_from(roots.len()).unwrap(), ancestors + segments);
    assert!(owner.root.native.input_path().is_some());
    assert!(
        owner
            .segments
            .iter()
            .all(|segment| segment.point.input_path().is_some())
    );
    (ancestors + segments, ancestors - 1, ancestors + segments)
}

fn check_opens(owner: &NamespaceAncestors) {
    let (nodes, physical, profiles) = inventory(owner);
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        recheck_chain(owner, VerificationControl::unbounded()).unwrap();
        let opens = count.finish().unwrap();
        assert_eq!(
            opens,
            2 * u64::try_from(native_opens()).unwrap() * nodes + 2 * profiles + 2 * physical
        );
        assert!(opens <= 8 * (nodes + 2 * physical + profiles) + 32);
    }
}

#[test]
fn namespace_owner_frame_opens_are_affine_for_original_deep_and_cross_mount_chains() {
    for depth in [4, 8, 16, 32] {
        let fixture = Scratch::created("namespace-owner-depth");
        let mut path = fixture.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        let setup = OpenCountScope::start().unwrap();
        let root = DirectoryIdentity::open(&path).unwrap();
        let Some(owner) = observed(&root).unwrap() else {
            setup.finish().unwrap();
            return;
        };
        let setup_opens = setup.finish().unwrap();
        let (nodes, physical, profiles) = inventory(&owner);
        assert!(nodes >= depth);
        assert!(
            setup_opens
                > 2 * u64::try_from(native_opens()).unwrap() * nodes + 2 * profiles + 2 * physical
        );
        check_opens(&owner);
    }
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let Some(owner) = observed(&root).unwrap() else {
        return;
    };
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_some() {
        assert!(owner.segments.len() >= 2);
    }
    check_opens(&owner);
}

#[test]
fn namespace_owner_frame_closing_requeries_original_aliases_before_return() {
    let fixture = Scratch::created("namespace-owner-closing");
    fs::create_dir(fixture.join("target")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    symlink("target", fixture.join("alias")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("alias")).unwrap();
    let Some(owner) = observed(&root).unwrap() else {
        return;
    };
    let (nodes, physical, profiles) = inventory(&owner);
    let segments = u64::try_from(owner.segments.len()).unwrap();
    let first_facts = u64::try_from(native_queries()).unwrap() * nodes
        + 8 * profiles
        + 5 * physical
        + 4 * segments;
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == first_facts {
            fs::remove_file(fixture.join("alias")).unwrap();
            symlink("other", fixture.join("alias")).unwrap();
        }
    };
    assert!(
        recheck_chain(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        )
        .is_err()
    );
    assert!(queries.get() > first_facts);
    assert!(recheck_chain(&owner, VerificationControl::unbounded()).is_err());
    fs::remove_file(fixture.join("alias")).unwrap();
    symlink("target", fixture.join("alias")).unwrap();
    fs::write(
        fixture.join("target/unrelated"),
        b"generic directory contents may change",
    )
    .unwrap();
    check_opens(&owner);
}

#[test]
fn namespace_owner_frame_requires_original_root_allocation_and_terminal_segment() {
    let fixture = Scratch::created("namespace-owner-roles");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    let Some(mut owner) = observed(&root).unwrap() else {
        return;
    };
    owner.root = DirectoryIdentity::bind(Arc::clone(&root.native)).unwrap();
    assert!(Arc::ptr_eq(&owner.root.native, &root.native));
    assert!(matches!(
        recheck_chain(&owner, VerificationControl::unbounded()),
        Err(MountAncestorError::Changed)
    ));
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let Some(mut owner) = observed(&root).unwrap() else {
        return;
    };
    if owner.segments.len() < 2 {
        assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_none());
        return;
    }
    owner.segments.pop();
    assert!(matches!(
        recheck_chain(&owner, VerificationControl::unbounded()),
        Err(MountAncestorError::Changed)
    ));
}

#[test]
fn namespace_owner_frame_checks_upper_tuple_and_original_physical_parent_before_kernel_reads() {
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let fixture = Scratch::created("namespace-other-upper");
    for change in 0..4 {
        let Some(mut owner) = observed(&root).unwrap() else {
            return;
        };
        if owner.segments.len() < 2 {
            assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_none());
            return;
        }
        match change {
            0 => owner.segments[0].mount.parent_id ^= 1,
            1 => {
                let replacement = DirectoryIdentity::open(&fixture).unwrap();
                // A valid independently observed upper segment still cannot replace the original physical parent.
                let Some(replacement) = mount_observed(&replacement) else {
                    return;
                };
                owner.segments[1] = replacement;
            }
            2 => owner.segments[0].mount.mount = owner.segments[1].mount.mount,
            3 => {
                owner.segments[1].mount.mount.id ^= 1;
                owner.segments[0].mount.parent_id = owner.segments[1].mount.mount.id;
            }
            _ => unreachable!(),
        }
        let roots = owner.segments.iter().flat_map(mount_checks::roots);
        let result =
            graph::verify_roots_controlled(roots, VerificationControl::unbounded(), |checked| {
                require_upper(&checked, &owner.segments[0], &owner.segments[1])
            });
        assert!(matches!(result, Err(MountAncestorError::Changed)));
        assert!(recheck_chain(&owner, VerificationControl::unbounded()).is_err());
    }
}
