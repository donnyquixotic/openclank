use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn directory(selected: SelectedComponent<'_>) -> Arc<NativeDirectory> {
    match selected {
        SelectedComponent::Directory(value) => value,
        SelectedComponent::Leaf(_) => panic!("expected directory"),
    }
}
fn native_queries(roots: &[&NativeDirectory]) -> u64 {
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    graph::verify_roots_controlled(
        roots.iter().copied(),
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    n.get()
}
fn queries(parent: &Arc<NativeDirectory>, kernel: &Procfs, reuse: bool) -> u64 {
    let cancel = CancellationToken::new();
    let mut recipes = DirectoryRecipes::new();
    if reuse {
        recipes
            .component(
                parent,
                OsStr::new("d"),
                kernel,
                VerificationControl::bounded(deadline(), &cancel),
            )
            .unwrap();
    }
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    recipes
        .component(
            parent,
            OsStr::new("d"),
            kernel,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    n.get()
}

#[test]
fn directory_recipes_share_exact_parent_and_name_without_merging_equivalent_parents() {
    let scratch = Scratch::created("directory-recipes-keys");
    fs::create_dir(scratch.join("d")).unwrap();
    let raw = OsStr::from_bytes(b"d-\xff");
    fs::create_dir(scratch.join(raw)).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let other = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let mut recipes = DirectoryRecipes::new();
    let control = VerificationControl::unbounded();
    let first = directory(
        recipes
            .component(&parent, OsStr::new("d"), &kernel, control)
            .unwrap(),
    );
    let repeated = directory(
        recipes
            .component(&parent, OsStr::new("d"), &kernel, control)
            .unwrap(),
    );
    let independent = directory(
        recipes
            .component(&other, OsStr::new("d"), &kernel, control)
            .unwrap(),
    );
    let native = directory(recipes.component(&parent, raw, &kernel, control).unwrap());
    assert!(Arc::ptr_eq(&first, &repeated));
    assert!(!Arc::ptr_eq(&first, &independent));
    assert_eq!(first.canonical_path(), independent.canonical_path());
    assert_ne!(first.canonical_path(), native.canonical_path());
    assert_eq!(recipes.children.len(), 3);
    let retained = Arc::downgrade(&parent);
    drop(parent);
    drop(first);
    drop(repeated);
    drop(native);
    assert!(retained.upgrade().is_some());
}

#[test]
fn directory_recipes_keep_every_leaf_independent_and_do_not_freeze_generic_directory_contents() {
    let scratch = Scratch::created("directory-recipes-leaves");
    fs::create_dir(scratch.join("d")).unwrap();
    symlink("d", scratch.join("alias")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let mut recipes = DirectoryRecipes::new();
    let control = VerificationControl::unbounded();
    let first = recipes
        .component(&parent, OsStr::new("alias"), &kernel, control)
        .unwrap();
    let second = recipes
        .component(&parent, OsStr::new("alias"), &kernel, control)
        .unwrap();
    let (SelectedComponent::Leaf(first), SelectedComponent::Leaf(second)) = (first, second) else {
        panic!("alias became directory")
    };
    let first = first.into_entry();
    let second = second.into_entry();
    assert_ne!(
        first.descriptor().as_raw_fd(),
        second.descriptor().as_raw_fd()
    );
    assert!(recipes.children.is_empty());
    let original = directory(
        recipes
            .component(&parent, OsStr::new("d"), &kernel, control)
            .unwrap(),
    );
    fs::write(scratch.join("d/new-child"), b"unread fixture").unwrap();
    let current = directory(
        recipes
            .component(&parent, OsStr::new("d"), &kernel, control)
            .unwrap(),
    );
    assert!(Arc::ptr_eq(&original, &current));
}

#[test]
fn directory_recipes_preserve_all_fresh_entry_checks_and_opened_mount_queries_on_reuse() {
    let scratch = Scratch::created("directory-recipes-census");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut recipes = DirectoryRecipes::new();
    let original = directory(
        recipes
            .component(
                &parent,
                OsStr::new("d"),
                &kernel,
                VerificationControl::bounded(deadline(), &cancel),
            )
            .unwrap(),
    );
    let fresh_n = Cell::new(0);
    let fresh_hook = || fresh_n.set(fresh_n.get() + 1);
    let count = OpenCountScope::start().unwrap();
    let fresh = directory(
        parent
            .select_component_under(
                OsStr::new("d"),
                &kernel,
                VerificationControl::with_query_hook(deadline(), &cancel, &fresh_hook),
            )
            .unwrap(),
    );
    let fresh_opens = count.finish().unwrap();
    let expected =
        fresh_n.get() + native_queries(&[&original]) + native_queries(&[&original, &fresh]) + 6;
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    let count = OpenCountScope::start().unwrap();
    let repeated = directory(
        recipes
            .component(
                &parent,
                OsStr::new("d"),
                &kernel,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap(),
    );
    assert!(Arc::ptr_eq(&original, &repeated));
    assert_eq!(n.get(), expected);
    assert_eq!(count.finish().unwrap(), fresh_opens + 20);
}

#[test]
fn directory_recipes_stop_after_every_actual_miss_and_hit_query() {
    let scratch = Scratch::created("directory-recipes-cancel");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    for reuse in [false, true] {
        for stop in 1..=queries(&parent, &kernel, reuse) {
            let cancel = CancellationToken::new();
            let mut recipes = DirectoryRecipes::new();
            if reuse {
                recipes
                    .component(
                        &parent,
                        OsStr::new("d"),
                        &kernel,
                        VerificationControl::bounded(deadline(), &cancel),
                    )
                    .unwrap();
            }
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                recipes.component(
                    &parent,
                    OsStr::new("d"),
                    &kernel,
                    VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                ),
                Err(PresentPathError::Entry(EntryError::Cancelled))
            ));
            assert_eq!(n.get(), stop);
            assert_eq!(recipes.children.len(), usize::from(reuse));
        }
    }
}

#[test]
fn directory_recipes_keep_deadlines_through_first_and_final_miss_and_hit_queries() {
    let scratch = Scratch::created("directory-recipes-expiry");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for reuse in [false, true] {
        for stop in [1, queries(&parent, &kernel, reuse)] {
            let mut recipes = DirectoryRecipes::new();
            if reuse {
                recipes
                    .component(
                        &parent,
                        OsStr::new("d"),
                        &kernel,
                        VerificationControl::bounded(deadline(), &cancel),
                    )
                    .unwrap();
            }
            let end = Instant::now() + Duration::from_millis(100);
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            assert!(matches!(
                recipes.component(
                    &parent,
                    OsStr::new("d"),
                    &kernel,
                    VerificationControl::with_query_hook(end, &cancel, &hook)
                ),
                Err(PresentPathError::Entry(EntryError::TimedOut))
            ));
            assert_eq!(n.get(), stop);
        }
    }
}

#[test]
fn directory_recipes_never_reclassify_a_captured_directory_as_missing_or_an_alias() {
    for alias in [false, true] {
        let scratch = Scratch::created("directory-recipes-mid-change");
        fs::create_dir(scratch.join("d")).unwrap();
        let parent = NativeDirectory::open(&scratch).unwrap();
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let mut recipes = DirectoryRecipes::new();
        let original = directory(
            recipes
                .component(
                    &parent,
                    OsStr::new("d"),
                    &kernel,
                    VerificationControl::bounded(deadline(), &cancel),
                )
                .unwrap(),
        );
        let before = native_queries(&[&original]);
        let missing_at = before + native_queries(&[&parent]) + 1;
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            if n.get() == before {
                fs::remove_dir(scratch.join("d")).unwrap();
                if alias {
                    symlink("elsewhere", scratch.join("d")).unwrap();
                }
            }
            if !alias && n.get() == missing_at {
                cancel.cancel();
            }
        };
        assert!(matches!(
            recipes.component(
                &parent,
                OsStr::new("d"),
                &kernel,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(PresentPathError::Entry(EntryError::Changed))
        ));
        assert!(Arc::ptr_eq(
            recipes.children.values().next().unwrap(),
            &original
        ));
        if !alias {
            assert_eq!(n.get(), missing_at);
            assert!(cancel.is_cancelled());
        }
    }
}

#[test]
fn directory_recipes_reject_collectors_from_different_original_roots_or_invocations() {
    use super::super::CatalogSelections;
    use crate::filesystem::identity::native_path::NativeComponent;
    let kernel = Procfs::open().unwrap();
    let other = Procfs::open().unwrap();
    let mut selections = CatalogSelections::new(&kernel);
    let original = selections
        .collector(VerificationControl::unbounded())
        .unwrap();
    for wrong_kernel in [false, true] {
        let mut foreign = CatalogSelections::new(if wrong_kernel { &other } else { &kernel });
        let mut collector = foreign.collector(VerificationControl::unbounded()).unwrap();
        if wrong_kernel {
            collector.root = Arc::clone(&original.root);
            collector.current = Arc::clone(&original.root);
        }
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            selections.select_step(
                &mut collector,
                NativeComponent::Current,
                VerificationControl::unbounded()
            ),
            Err(PresentPathError::Entry(EntryError::Changed))
        ));
        assert_eq!(count.finish().unwrap(), 0);
    }
}

#[test]
fn directory_recipes_reject_a_different_observed_object_even_after_original_name_restoration() {
    let scratch = Scratch::created("directory-recipes-restoration");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut recipes = DirectoryRecipes::new();
    let original = directory(
        recipes
            .component(
                &parent,
                OsStr::new("d"),
                &kernel,
                VerificationControl::bounded(deadline(), &cancel),
            )
            .unwrap(),
    );
    let first = native_queries(&[&original]);
    let fresh = Cell::new(0);
    let probe = || fresh.set(fresh.get() + 1);
    parent
        .select_component_under(
            OsStr::new("d"),
            &kernel,
            VerificationControl::with_query_hook(deadline(), &cancel, &probe),
        )
        .unwrap();
    let n = Cell::new(0);
    let hook = || {
        n.set(n.get() + 1);
        if n.get() == first {
            fs::rename(scratch.join("d"), scratch.join("original")).unwrap();
            fs::create_dir(scratch.join("d")).unwrap();
        }
        if n.get() == first + fresh.get() {
            fs::rename(scratch.join("d"), scratch.join("observed")).unwrap();
            fs::rename(scratch.join("original"), scratch.join("d")).unwrap();
        }
    };
    assert!(matches!(
        recipes.component(
            &parent,
            OsStr::new("d"),
            &kernel,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    original.recheck().unwrap();
    assert!(Arc::ptr_eq(
        recipes.children.values().next().unwrap(),
        &original
    ));
}

#[test]
fn directory_recipes_compare_held_objects_even_when_named_sweeps_can_each_observe_their_original() {
    let scratch = Scratch::created("directory-recipes-held-objects");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let original = parent.open_child(OsStr::new("d")).unwrap();
    fs::rename(scratch.join("d"), scratch.join("first")).unwrap();
    fs::create_dir(scratch.join("d")).unwrap();
    let current = parent.open_child(OsStr::new("d")).unwrap();
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || {
        n.set(n.get() + 1);
        if n.get() == 8 || n.get() == 36 {
            fs::rename(scratch.join("d"), scratch.join("second")).unwrap();
            fs::rename(scratch.join("first"), scratch.join("d")).unwrap();
        }
        if n.get() == 16 {
            fs::rename(scratch.join("d"), scratch.join("first")).unwrap();
            fs::rename(scratch.join("second"), scratch.join("d")).unwrap();
        }
    };
    assert!(matches!(
        require_original_object(
            &original,
            &current,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    assert_eq!(n.get(), 28);
}
