use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::name_profile::directory_mount;
use crate::filesystem::identity::native::fixture_local_opens as native_opens;
use crate::fixture::Scratch;
use std::fs;

#[test]
fn pending_mount_physical_relation_checks_the_actual_opened_parent_mount() {
    let scratch = Scratch::created("pending-mount-physical");
    fs::create_dir_all(scratch.join("a/w")).unwrap();
    let root = NativeDirectory::open(&scratch.join("a/w")).unwrap();
    let point = NativeDirectory::open(&scratch).unwrap();
    let wanted = match directory_mount(&point) {
        Err(NameProfileError::Unsupported)
            if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() =>
        {
            return;
        }
        result => result.unwrap(),
    };
    let mut walk =
        ParentSelectionWalk::start(root, &point, VerificationControl::unbounded()).unwrap();
    assert!(walk.select_parent().unwrap());
    for field in 0..3 {
        let mut wrong = wanted;
        match field {
            0 => wrong.id ^= 1,
            1 => wrong.major ^= 1,
            2 => wrong.minor ^= 1,
            _ => unreachable!(),
        }
        let roots = walk
            .departed
            .iter()
            .map(AsRef::as_ref)
            .chain([walk.current.as_ref(), walk.target]);
        let count = OpenCountScope::start().unwrap();
        let result =
            graph::verify_roots_controlled(roots, VerificationControl::unbounded(), |checked| {
                recheck_relations(&walk, &checked, wrong)
            });
        assert!(matches!(result, Err(MountAncestorError::Changed)));
        assert_eq!(
            count.finish().unwrap(),
            u64::try_from(3 * native_opens() + 1).unwrap()
        );
    }
    let roots = walk
        .departed
        .iter()
        .map(AsRef::as_ref)
        .chain([walk.current.as_ref(), walk.target]);
    let result =
        graph::verify_roots_controlled(roots, VerificationControl::unbounded(), |checked| {
            facts(&walk, &checked, wanted)
        });
    assert!(matches!(result, Err(MountAncestorError::Changed)));
}

#[test]
fn pending_profile_refuses_actual_procfs_before_opening_a_readable_handle() {
    let directory = NativeDirectory::open(std::path::Path::new("/proc")).unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let queries = std::cell::Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let count = OpenCountScope::start().unwrap();
    let result = directory_mount_pending(PendingProfile {
        directory: directory.directory(),
        control: VerificationControl::with_query_hook(deadline, &cancel, &hook),
        owner: PhantomData,
    });
    assert!(matches!(result, Err(NameProfileError::Unsupported)));
    assert_eq!(queries.get(), 1);
    assert_eq!(count.finish().unwrap(), 0);
}
