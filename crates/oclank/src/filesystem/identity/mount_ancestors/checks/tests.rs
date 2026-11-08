use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::mount_ancestors::tests::observed;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn mount_owner_frame_directory_opens_are_affine_for_original_deep_chains() {
    for depth in [4, 8, 16, 32] {
        let fixture = Scratch::created("mount-owner-depth");
        let mut path = fixture.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        let setup = OpenCountScope::start().unwrap();
        let root = DirectoryIdentity::open(&path).unwrap();
        let Some(owner) = observed(&root) else {
            setup.finish().unwrap();
            return;
        };
        let setup_opens = setup.finish().unwrap();
        let ancestors = u64::try_from(owner.ancestors.len()).unwrap();
        let nodes = ancestors + 1;
        let edges = 2 * (ancestors - 1);
        let profiles = ancestors + 1;
        assert!(ancestors >= depth);
        assert!(Arc::ptr_eq(&owner.root.native, &owner.ancestors[0]));
        assert!(!Arc::ptr_eq(&owner.point, owner.ancestors.last().unwrap()));
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner
                .recheck_chain_controlled(VerificationControl::unbounded())
                .unwrap();
            let actual = count.finish().unwrap();
            assert_eq!(
                actual,
                2 * u64::try_from(native_opens()).unwrap() * (ancestors + 1) + 4 * ancestors
            );
            assert!(actual <= 8 * (nodes + edges + profiles) + 32);
            assert!(setup_opens > actual);
        }
    }
}

#[test]
fn mount_owner_frame_closing_refuses_a_changed_original_alias_and_requeries_after_return() {
    let fixture = Scratch::created("mount-owner-closing");
    fs::create_dir(fixture.join("target")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    symlink("target", fixture.join("alias")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("alias")).unwrap();
    let Some(owner) = observed(&root) else {
        return;
    };
    let ancestors = owner.ancestors.len();
    let nodes = ancestors + 1;
    let first_facts = native_queries() * nodes + 8 * (ancestors + 1) + 5 * (ancestors - 1) + 4;
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == first_facts {
            fs::remove_file(fixture.join("alias")).unwrap();
            symlink("other", fixture.join("alias")).unwrap();
        }
    };
    assert!(matches!(
        owner.recheck_chain_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook
        )),
        Err(MountAncestorError::Identity(IdentityError::Changed))
    ));
    assert!(queries.get() > first_facts);
    assert!(
        owner
            .recheck_chain_controlled(VerificationControl::unbounded())
            .is_err()
    );
    fs::remove_file(fixture.join("alias")).unwrap();
    symlink("target", fixture.join("alias")).unwrap();
    fs::write(
        fixture.join("target/unrelated"),
        b"generic directory contents may change",
    )
    .unwrap();
    let count = OpenCountScope::start().unwrap();
    owner
        .recheck_chain_controlled(VerificationControl::unbounded())
        .unwrap();
    assert_eq!(
        count.finish().unwrap(),
        2 * u64::try_from(native_opens() * (ancestors + 1)).unwrap()
            + 4 * u64::try_from(ancestors).unwrap()
    );
}

#[test]
fn physical_parent_leaf_requires_exact_frame_membership_and_the_actual_opened_mount() {
    let fixture = Scratch::created("mount-parent-membership");
    fs::create_dir(fixture.join("child")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("child")).unwrap();
    let Some(owner) = observed(&root) else {
        return;
    };
    let child = owner.ancestors[0].as_ref();
    let parent = owner.ancestors[1].as_ref();
    let other = NativeDirectory::open(parent.canonical_path()).unwrap();
    let count = OpenCountScope::start().unwrap();
    let result = graph::verify_roots_controlled(
        [child, parent],
        VerificationControl::unbounded(),
        |checked| require_parent(&checked, child, &other, owner.mount.mount),
    );
    assert!(matches!(
        result,
        Err(MountAncestorError::Identity(IdentityError::Verification(
            VerificationError::MissingDependency
        )))
    ));
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(2 * native_opens()).unwrap()
    );
    let other_child = NativeDirectory::open(child.canonical_path()).unwrap();
    let count = OpenCountScope::start().unwrap();
    let result = graph::verify_roots_controlled(
        [child, parent],
        VerificationControl::unbounded(),
        |checked| require_parent(&checked, &other_child, parent, owner.mount.mount),
    );
    assert!(matches!(
        result,
        Err(MountAncestorError::Identity(IdentityError::Verification(
            VerificationError::MissingDependency
        )))
    ));
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(2 * native_opens()).unwrap()
    );
    let mut wrong = owner.mount.mount;
    wrong.id ^= 1;
    let count = OpenCountScope::start().unwrap();
    let result = graph::verify_roots_controlled(
        [child, parent],
        VerificationControl::unbounded(),
        |checked| require_parent(&checked, child, parent, wrong),
    );
    assert!(matches!(result, Err(MountAncestorError::Changed)));
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(2 * native_opens() + 1).unwrap()
    );
}

#[test]
fn physical_parent_leaf_detects_current_relation_changes_before_graph_closing() {
    for restore_child in [false, true] {
        let fixture = Scratch::created("mount-parent-object");
        fs::create_dir_all(fixture.join("parent/child")).unwrap();
        let root = DirectoryIdentity::open(&fixture.join("parent/child")).unwrap();
        let Some(owner) = observed(&root) else {
            return;
        };
        let child = owner.ancestors[0].as_ref();
        let parent = owner.ancestors[1].as_ref();
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == 2 * native_queries() {
                fs::rename(fixture.join("parent"), fixture.join("retired")).unwrap();
                fs::create_dir(fixture.join("parent")).unwrap();
                if restore_child {
                    fs::rename(fixture.join("retired/child"), fixture.join("parent/child"))
                        .unwrap();
                }
            }
        };
        let count = OpenCountScope::start().unwrap();
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = graph::verify_roots_controlled([child, parent], control, |checked| {
            require_parent(&checked, child, parent, owner.mount.mount)
        });
        if restore_child {
            assert!(matches!(result, Err(MountAncestorError::Changed)));
            assert_eq!(queries.get(), 2 * native_queries() + 4);
        } else {
            assert!(matches!(
                result,
                Err(MountAncestorError::Identity(IdentityError::Changed))
            ));
            assert_eq!(queries.get(), 2 * native_queries() + 2);
        }
        assert_eq!(
            count.finish().unwrap(),
            u64::try_from(2 * native_opens() + 1).unwrap()
        );
        assert!(
            owner
                .recheck_chain_controlled(VerificationControl::unbounded())
                .is_err()
        );
    }
}

#[test]
fn mount_owner_frame_rejects_mismatched_original_endpoint_roles() {
    let fixture = Scratch::created("mount-owner-root-role");
    fs::create_dir(fixture.join("original")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("original")).unwrap();
    for wrong_root in [false, true] {
        let Some(mut owner) = observed(&root) else {
            return;
        };
        if wrong_root {
            owner.root = DirectoryIdentity::open(&fixture.join("other")).unwrap();
        } else {
            owner.ancestors.pop();
        }
        assert!(matches!(
            owner.recheck_chain_controlled(VerificationControl::unbounded()),
            Err(MountAncestorError::Changed)
        ));
    }
}
