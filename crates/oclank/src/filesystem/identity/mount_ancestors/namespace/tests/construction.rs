use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::collections::HashSet;

fn measure(root: &Arc<DirectoryIdentity>) -> Option<(usize, usize, usize, u64, u64)> {
    let count = OpenCountScope::start().unwrap();
    let owner = observed(root).unwrap();
    let opens = count.finish().unwrap();
    let owner = owner?;
    let fresh_count = OpenCountScope::start().unwrap();
    let fresh = observed(root).unwrap().unwrap();
    assert_eq!(fresh_count.finish().unwrap(), opens);
    assert!(!Arc::ptr_eq(
        &owner.segments[0].point,
        &fresh.segments[0].point
    ));
    let segments = owner.segments.len();
    let ancestors = owner.directories().count();
    let nodes: HashSet<_> = owner.native_roots().map(std::ptr::from_ref).collect();
    let mut entry = HashSet::new();
    let mut original = Some(root.native.as_ref());
    while let Some(directory) = original {
        assert!(entry.insert(std::ptr::from_ref(directory)));
        original = directory.original_anchor();
    }
    assert!(entry.is_subset(&nodes));
    assert_eq!(nodes.len(), ancestors + segments);
    let physical = ancestors - 1;
    let profiles = ancestors + segments;
    let kernel_subjects = 4 * segments;
    let entry_nodes = entry.len();
    let entry_edges = entry_nodes - 1;
    let entry_profiles = 1;
    let entry_bound = 8 * (entry_nodes + entry_edges + entry_profiles) + 32;
    let final_bound = 8 * (nodes.len() + 2 * physical + profiles + kernel_subjects) + 32;
    let bound = u64::try_from(entry_bound + final_bound + 8 * physical + 8).unwrap();
    Some((ancestors, segments, nodes.len(), opens, bound))
}

#[test]
fn namespace_complete_construction_counts_all_segments_and_final_kernel_proofs() {
    let mut metrics = Vec::new();
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("namespace-construction");
        let mut path = scratch.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        let root = DirectoryIdentity::open(&path).unwrap();
        let Some(metric) = measure(&root) else {
            return;
        };
        metrics.push((depth, metric));
    }
    let Some(root) = cross_mount().unwrap() else {
        return;
    };
    let Some(metric) = measure(&root) else {
        return;
    };
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_some() {
        assert!(metric.1 >= 2);
    }
    metrics.push((0, metric));
    assert!(
        metrics
            .iter()
            .all(|(_, (_, _, _, opens, bound))| opens <= bound),
        "{metrics:?}"
    );
}

#[test]
fn complete_mount_and_namespace_frames_close_original_aliases_after_kernel_reads() {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;

    for namespace in [false, true] {
        let scratch = Scratch::created("complete-ancestry-closing");
        fs::create_dir(scratch.join("target")).unwrap();
        fs::create_dir(scratch.join("other")).unwrap();
        symlink("target", scratch.join("alias")).unwrap();
        let root = DirectoryIdentity::open(&scratch.join("alias")).unwrap();
        let Some(owner) = observed(&root).unwrap() else {
            return;
        };
        assert_eq!(owner.segments.len(), 1);
        let ancestors = owner.directories().count();
        let nodes = ancestors + 1;
        let first_facts = 16 * nodes + 5 * (ancestors - 1) + 4;
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == first_facts {
                fs::remove_file(scratch.join("alias")).unwrap();
                symlink("other", scratch.join("alias")).unwrap();
            }
        };
        let deadline = deadline();
        let verify = |control| {
            if namespace {
                owner.recheck_controlled(deadline, &cancel, control)
            } else {
                owner.segments[0].recheck_controlled(deadline, &cancel, control)
            }
        };
        assert!(matches!(
            verify(VerificationControl::with_query_hook(
                deadline, &cancel, &hook
            )),
            Err(MountAncestorError::Identity(IdentityError::Changed))
        ));
        assert!(queries.get() > first_facts);
        assert!(verify(VerificationControl::unbounded()).is_err());
        fs::remove_file(scratch.join("alias")).unwrap();
        symlink("target", scratch.join("alias")).unwrap();
        fs::write(
            scratch.join("target/unrelated"),
            b"permitted generic directory change",
        )
        .unwrap();
        verify(VerificationControl::unbounded()).unwrap();
    }
}

#[test]
fn namespace_complete_construction_counts_retained_child_selection_dependencies() {
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("namespace-child-construction");
        let mut root = DirectoryIdentity::open(&scratch).unwrap();
        for _ in 0..depth {
            fs::create_dir(Path::new(root.recorded_path()).join("d")).unwrap();
            root = root.open_child(std::ffi::OsStr::new("d")).unwrap();
        }
        assert!(root.native.original_anchor().is_some());
        let Some((_, _, _, opens, bound)) = measure(&root) else {
            return;
        };
        assert!(opens <= bound, "{opens} exceeds {bound} at depth{depth}");
    }
}
