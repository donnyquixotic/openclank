use super::*;
use crate::fixture::Scratch;
use std::fs;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn fixture() -> (Scratch, Arc<DirectoryIdentity>) {
    let fixture = Scratch::created("mount-ancestors");
    fs::create_dir_all(fixture.join("a/w")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("a/w")).unwrap();
    (fixture, root)
}

pub(super) fn observed(root: &Arc<DirectoryIdentity>) -> Option<MountAncestors> {
    let result = MountAncestors::observe(Arc::clone(root), deadline(), &CancellationToken::new());
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_some() {
        return Some(
            result.unwrap_or_else(|error| panic!("required supported fixture refused: {error}")),
        );
    }
    match result {
        Ok(observation) => Some(observation),
        Err(
            MountAncestorError::Name(NameProfileError::Unsupported)
            | MountAncestorError::Kernel(ProcfsError::Table(
                super::super::mount_table::MountTableError::Ambiguous
                | super::super::mount_table::MountTableError::Subtree,
            )),
        ) => None,
        Err(error) => panic!("native mount fixture failed: {error}"),
    }
}

#[test]
fn mount_ancestors_bind_original_worktree_to_actual_mount_point() {
    let (_fixture, root) = fixture();
    let Some(observation) = observed(&root) else {
        return;
    };
    assert!(observation.ancestors.len() >= 3);
    require_same(&observation.ancestors[0], &root.native).unwrap();
    require_same(observation.ancestors.last().unwrap(), &observation.point).unwrap();
    assert_eq!(
        observation.point.canonical_path().as_os_str().as_bytes(),
        observation.mount.mount_point
    );
    for held in &observation.ancestors {
        assert_eq!(directory_mount(held).unwrap(), observation.mount.mount);
    }
    for wrong in [
        MountIdentity {
            id: observation.mount.mount.id ^ 1,
            ..observation.mount.mount
        },
        MountIdentity {
            major: observation.mount.mount.major ^ 1,
            ..observation.mount.mount
        },
        MountIdentity {
            minor: observation.mount.mount.minor ^ 1,
            ..observation.mount.mount
        },
    ] {
        assert!(matches!(
            require_mount(&root.native, wrong),
            Err(MountAncestorError::Changed)
        ));
    }
    observation
        .recheck(deadline(), &CancellationToken::new())
        .unwrap();
    observation
        .recheck(deadline(), &CancellationToken::new())
        .unwrap();
}

#[test]
fn mount_ancestors_refuse_replaced_original_worktree_names() {
    let (fixture, root) = fixture();
    let Some(observation) = observed(&root) else {
        return;
    };
    fs::rename(fixture.join("a/w"), fixture.join("a/old")).unwrap();
    fs::create_dir(fixture.join("a/w")).unwrap();
    assert!(
        observation
            .recheck(deadline(), &CancellationToken::new())
            .is_err()
    );
}

#[test]
fn mount_ancestors_require_physical_reachability_instead_of_mount_or_name_prefixes() {
    let (fixture, root) = fixture();
    let Some(observation) = observed(&root) else {
        return;
    };
    fs::create_dir(fixture.join("a/w-other")).unwrap();
    let wrong = NativeDirectory::open(&fixture.join("a/w-other")).unwrap();
    let result = collect_ancestors(
        Arc::clone(&root.native),
        &wrong,
        observation.mount.mount,
        || Ok(()),
    );
    assert!(result.is_err());
}

#[test]
fn mount_ancestors_recheck_complete_tuple_and_every_retained_parent() {
    let (_fixture, root) = fixture();
    for changed in 0..6 {
        let Some(mut observation) = observed(&root) else {
            return;
        };
        match changed {
            0 => observation.mount.parent_id ^= 1,
            1 => observation.mount.mount_point.push(b'x'),
            2 => observation.mount.mount.id ^= 1,
            3 => observation.ancestors.clear(),
            4 => observation.ancestors.reverse(),
            5 => {
                observation.ancestors.remove(1);
            }
            _ => unreachable!(),
        }
        assert!(
            observation
                .recheck(deadline(), &CancellationToken::new())
                .is_err()
        );
    }
}

#[test]
fn mount_ancestors_obey_cancellation_and_existing_finite_deadline() {
    let (_fixture, root) = fixture();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        MountAncestors::observe(Arc::clone(&root), deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    assert!(matches!(
        MountAncestors::observe(Arc::clone(&root), Instant::now(), &CancellationToken::new()),
        Err(MountAncestorError::TimedOut)
    ));
    let Some(observation) = observed(&root) else {
        return;
    };
    assert!(matches!(
        observation.recheck(deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    assert!(matches!(
        observation.recheck(Instant::now(), &CancellationToken::new()),
        Err(MountAncestorError::TimedOut)
    ));
    let result = collect_ancestors(
        Arc::clone(&root.native),
        &observation.point,
        observation.mount.mount,
        || Err(MountAncestorError::Cancelled),
    );
    assert!(matches!(result, Err(MountAncestorError::Cancelled)));
}

mod constructors;

mod controls;

mod selection_walk;
