use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;

#[test]
fn mount_selection_walk_complete_observation_counts_entry_capture_and_final_kernel_proofs() {
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("mount-selection-depth");
        let mut path = scratch.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        let root = DirectoryIdentity::open(&path).unwrap();
        let Some(baseline) = observed(&root) else {
            return;
        };
        let edges = u64::try_from(baseline.ancestors.len() - 1).unwrap();
        let nodes = edges + 2;
        let profiles = edges + 2;
        let entry_bound = 8 * (1 + 1) + 32;
        let final_bound = 8 * (nodes + 2 * edges + profiles + 4) + 32;
        let mut previous = None;
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            let observation =
                MountAncestors::observe(Arc::clone(&root), deadline(), &CancellationToken::new())
                    .unwrap();
            let opens = count.finish().unwrap();
            assert_eq!(observation.ancestors.len(), baseline.ancestors.len());
            assert!(
                opens <= entry_bound + final_bound + 8 * edges + 8,
                "{edges} edges, {opens} opens"
            );
            if let Some(previous) = previous {
                assert_eq!(opens, previous);
            }
            previous = Some(opens);
        }
    }
}

#[test]
fn mount_selection_walk_counts_full_collector_construction_with_original_point_and_profiles() {
    let scratch = Scratch::created("mount-selection-collector");
    let Some(wanted) = controls::fixture_mount(&NativeDirectory::open(&scratch).unwrap()).unwrap()
    else {
        return;
    };
    for depth in [4, 8, 16, 32] {
        let mut path = scratch.join(format!("depth-{depth}"));
        fs::create_dir(&path).unwrap();
        let target = NativeDirectory::open(&path).unwrap();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        let root = NativeDirectory::open(&path).unwrap();
        let count = OpenCountScope::start().unwrap();
        let selected = collect_ancestors(Arc::clone(&root), &target, wanted, || Ok(())).unwrap();
        let opens = count.finish().unwrap();
        let depth = u64::try_from(depth).unwrap();
        assert_eq!(u64::try_from(selected.len()).unwrap(), depth + 1);
        assert!(Arc::ptr_eq(&selected[0], &root));
        assert_eq!(
            opens,
            u64::try_from(native_opens()).unwrap() * (4 * depth + 10) + 7 * depth + 9
        );
        let entry_bound = 8 * (2 + 2) + 32;
        let final_bound = 8 * ((depth + 2) + 2 * depth + (depth + 2)) + 32;
        assert!(opens <= entry_bound + final_bound + 8 * depth + 8);
    }
}

#[test]
fn mount_selection_walk_final_checks_keep_departed_child_and_original_point_names() {
    for point_changed in [false, true] {
        let scratch = Scratch::created("mount-selection-originals");
        fs::create_dir_all(scratch.join("a/w")).unwrap();
        let point = NativeDirectory::open(&scratch).unwrap();
        let parent = point.open_child(OsStr::new("a")).unwrap();
        let root = parent.open_child(OsStr::new("w")).unwrap();
        let Some(wanted) = controls::fixture_mount(&point).unwrap() else {
            return;
        };
        let callbacks = Cell::new(0);
        let result = collect_ancestors(root, &point, wanted, || {
            callbacks.set(callbacks.get() + 1);
            if callbacks.get() == 2 {
                if point_changed {
                    let retired = scratch.with_extension("retired");
                    fs::rename(scratch.as_ref(), &retired).unwrap();
                    fs::create_dir(scratch.as_ref()).unwrap();
                    fs::rename(retired, scratch.join("retired")).unwrap();
                } else {
                    fs::rename(scratch.join("a/w"), scratch.join("a/retired")).unwrap();
                    fs::create_dir(scratch.join("a/w")).unwrap();
                }
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(callbacks.get() >= 2);
    }
}

#[test]
fn mount_selection_walk_closing_checks_original_point_alias_after_both_held_fact_passes() {
    let scratch = Scratch::created("mount-selection-point-alias");
    fs::create_dir_all(scratch.join("a/w")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    std::os::unix::fs::symlink(".", scratch.join("alias")).unwrap();
    let root = NativeDirectory::open(&scratch.join("a/w")).unwrap();
    let point = NativeDirectory::open(&scratch.join("alias")).unwrap();
    let Some(wanted) = controls::fixture_mount(&point).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get()
            == 14 * native_queries() + 118 + 4 * usize::from(fixture_metadata_enabled())
        {
            fs::remove_file(scratch.join("alias")).unwrap();
            std::os::unix::fs::symlink("other", scratch.join("alias")).unwrap();
        }
    };
    assert!(
        collect_ancestors_controlled(
            Arc::clone(&root),
            &point,
            wanted,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            || Ok(())
        )
        .is_err()
    );
    assert!(
        queries.get() > 14 * native_queries() + 118 + 4 * usize::from(fixture_metadata_enabled())
    );
    assert!(collect_ancestors(Arc::clone(&root), &point, wanted, || Ok(())).is_err());
    fs::remove_file(scratch.join("alias")).unwrap();
    std::os::unix::fs::symlink(".", scratch.join("alias")).unwrap();
    fs::write(
        scratch.join("unrelated"),
        b"ordinary directory contents may change",
    )
    .unwrap();
    assert_eq!(
        collect_ancestors(root, &point, wanted, || Ok(()))
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn mount_selection_walk_original_deadline_withholds_candidate_after_final_query() {
    let scratch = Scratch::created("mount-selection-final-deadline");
    let root = NativeDirectory::open(&scratch).unwrap();
    let Some(wanted) = controls::fixture_mount(&root).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 6 * native_queries() + 78 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        collect_ancestors_controlled(
            Arc::clone(&root),
            &root,
            wanted,
            VerificationControl::with_query_hook(deadline, &cancel, &hook),
            || Ok(())
        ),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(queries.get(), 6 * native_queries() + 78);
}
