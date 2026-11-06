use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::mount_table::MountTableError;
use crate::filesystem::identity::name_profile::NameProfileError;
use crate::filesystem::identity::procfs::ProcfsError;
use crate::fixture::Scratch;

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

pub(super) fn observed(
    root: &Arc<DirectoryIdentity>,
) -> Result<Option<NamespaceAncestors>, MountAncestorError> {
    match NamespaceAncestors::observe(Arc::clone(root), deadline(), &CancellationToken::new()) {
        Err(
            MountAncestorError::Name(NameProfileError::Unsupported)
            | MountAncestorError::Kernel(ProcfsError::Table(
                MountTableError::Ambiguous | MountTableError::Subtree,
            )),
        ) if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() => Ok(None),
        result => result.map(Some),
    }
}

pub(super) fn cross_mount() -> Result<Option<Arc<DirectoryIdentity>>, IdentityError> {
    match DirectoryIdentity::open(Path::new("/boot")) {
        Err(IdentityError::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound
                && std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_none() =>
        {
            Ok(None)
        }
        result => result.map(Some),
    }
}

#[test]
fn namespace_ancestors_retain_actual_physical_names_and_objects_through_root() {
    let fixture = Scratch::created("namespace-ancestors");
    fs::create_dir_all(fixture.join("a/w")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("a/w")).unwrap();
    let Some(observation) = observed(&root).unwrap() else {
        return;
    };
    assert!(Arc::ptr_eq(&root, &observation.root));
    let paths: Vec<_> = observation
        .directories()
        .map(|held| held.canonical_path())
        .collect();
    let expected: Vec<_> = Path::new(root.recorded_path()).ancestors().collect();
    assert_eq!(paths, expected);
    for held in observation.directories() {
        let named = fs::metadata(held.canonical_path()).unwrap();
        let actual = held.directory().0.dir_metadata().unwrap();
        assert_eq!(
            (named.dev(), named.ino()),
            (
                cap_fs_ext::MetadataExt::dev(&actual),
                cap_fs_ext::MetadataExt::ino(&actual)
            )
        );
    }
    observation
        .recheck(deadline(), &CancellationToken::new())
        .unwrap();
}

#[test]
fn namespace_ancestors_prove_a_real_unique_full_ext_mount_above_another() {
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let Some(observation) = observed(&root).unwrap() else {
        return;
    };
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_none()
        && observation.segments.len() == 1
    {
        return;
    }
    assert!(observation.segments.len() >= 2);
    for pair in observation.segments.windows(2) {
        let lower = pair[0].mount.mount;
        let upper = pair[1].mount.mount;
        assert_ne!(lower.id, upper.id);
        assert_ne!((lower.major, lower.minor), (upper.major, upper.minor));
        assert_eq!(pair[0].mount.parent_id, upper.id);
    }
    assert_eq!(
        observation.directories().last().unwrap().canonical_path(),
        Path::new("/")
    );
    observation
        .recheck(deadline(), &CancellationToken::new())
        .unwrap();
    let mut lower = MountAncestors::observe(root, deadline(), &CancellationToken::new()).unwrap();
    let parent = lower.point.parent().unwrap().unwrap();
    let mount = directory_mount(&parent).unwrap();
    lower.mount.parent_id = mount.id ^ 1;
    assert!(matches!(
        require_upper_mount(&lower, &parent),
        Err(MountAncestorError::Changed)
    ));
    lower.mount.parent_id = mount.id;
    lower.mount.mount = mount;
    assert!(matches!(
        require_upper_mount(&lower, &parent),
        Err(MountAncestorError::Changed)
    ));
}

#[test]
fn namespace_ancestors_refuse_an_actual_upper_alias_after_a_supported_lower_mount() {
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_UPPER_ALIAS_REFUSAL").is_none() {
        return;
    }
    let root = cross_mount().unwrap().unwrap();
    let lower =
        MountAncestors::observe(Arc::clone(&root), deadline(), &CancellationToken::new()).unwrap();
    assert_ne!(lower.point.canonical_path(), Path::new("/"));
    assert!(matches!(
        NamespaceAncestors::observe(root, deadline(), &CancellationToken::new()),
        Err(MountAncestorError::Kernel(ProcfsError::Table(
            MountTableError::Ambiguous | MountTableError::Subtree
        )))
    ));
}

#[test]
fn namespace_ancestors_reject_changed_original_worktree_and_parent_names() {
    for target in ["a/w", "a"] {
        let fixture = Scratch::created("namespace-originals");
        fs::create_dir_all(fixture.join("a/w")).unwrap();
        let root = DirectoryIdentity::open(&fixture.join("a/w")).unwrap();
        let Some(observation) = observed(&root).unwrap() else {
            return;
        };
        fs::rename(fixture.join(target), fixture.join("old")).unwrap();
        fs::create_dir_all(fixture.join("a/w")).unwrap();
        assert!(
            observation
                .recheck(deadline(), &CancellationToken::new())
                .is_err()
        );
    }
}

#[test]
fn namespace_ancestors_recheck_original_segments_upper_tuples_and_root_termination() {
    let fixture = Scratch::created("namespace-segments");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    for change in 0..5 {
        let Some(mut observation) = observed(&root).unwrap() else {
            return;
        };
        match change {
            0 => observation.segments.clear(),
            1 => observation.root = DirectoryIdentity::open(&fixture).unwrap(),
            2 => observation.segments[0].mount.parent_id ^= 1,
            3 => {
                observation.segments[0].ancestors.remove(0);
            }
            4 => observation.segments[0].ancestors.reverse(),
            _ => unreachable!(),
        }
        assert!(
            observation
                .recheck(deadline(), &CancellationToken::new())
                .is_err()
        );
    }
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    for change in 0..6 {
        let Some(mut observation) = observed(&root).unwrap() else {
            return;
        };
        if observation.segments.len() < 2 {
            return;
        }
        match change {
            0 => {
                observation.segments.pop();
            }
            1 => {
                observation.segments.remove(0);
            }
            2 => observation.segments.reverse(),
            3 => observation.segments.last_mut().unwrap().mount.parent_id ^= 1,
            4 => observation.segments.last_mut().unwrap().ancestors.clear(),
            5 => {
                *observation.segments.last_mut().unwrap() = MountAncestors::observe(
                    DirectoryIdentity::open(Path::new("/tmp")).unwrap(),
                    deadline(),
                    &CancellationToken::new(),
                )
                .unwrap();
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
fn namespace_ancestors_obey_cancellation_and_the_existing_finite_deadline() {
    let fixture = Scratch::created("namespace-cancellation");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        NamespaceAncestors::observe(Arc::clone(&root), deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    assert!(matches!(
        NamespaceAncestors::observe(Arc::clone(&root), Instant::now(), &CancellationToken::new()),
        Err(MountAncestorError::TimedOut)
    ));
    let Some(observation) = observed(&root).unwrap() else {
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
}

mod controls;

#[test]
fn namespace_within_frame_reads_every_original_kernel_tuple_including_terminal_parent() {
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let Some(mut owner) = observed(&root).unwrap() else {
        return;
    };
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_some() {
        assert!(owner.segments.len() >= 2);
    }
    for index in 0..owner.segments.len() {
        owner.segments[index].mount.parent_id ^= 1;
        assert!(matches!(
            owner.read_tables(deadline(), &CancellationToken::new()),
            Err(MountAncestorError::Changed)
        ));
        owner.segments[index].mount.parent_id ^= 1;
    }
    owner.segments.last_mut().unwrap().mount.parent_id ^= 1;
    let cancel = CancellationToken::new();
    let deadline = deadline();
    let result = crate::filesystem::identity::native::graph::verify_roots_controlled(
        owner.native_roots(),
        VerificationControl::bounded(deadline, &cancel),
        |checked| owner.recheck_within(&checked, deadline, &cancel),
    );
    assert!(matches!(result, Err(MountAncestorError::Changed)));
}
