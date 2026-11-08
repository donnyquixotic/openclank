use super::*;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::present_path::selections::CatalogSelections;
use crate::filesystem::identity::present_path::{NativeComponent, Procfs};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn queries(child: &Arc<NativeDirectory>, reuse: bool) -> u64 {
    let mut recipes = DirectoryRecipes::new();
    if reuse {
        recipes
            .parent(child, VerificationControl::unbounded())
            .unwrap();
    }
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let hook = || count.set(count.get() + 1);
    recipes
        .parent(
            child,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    count.get()
}

fn native_queries(directory: &NativeDirectory) -> u64 {
    let count = Cell::new(0);
    let cancel = CancellationToken::new();
    let hook = || count.set(count.get() + 1);
    directory
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ))
        .unwrap();
    count.get()
}

#[test]
fn parent_recipes_retain_exact_original_child_allocations_and_original_parents() {
    let scratch = Scratch::created("parent-recipes-keys");
    let child = NativeDirectory::open(&scratch).unwrap();
    let other = NativeDirectory::open(&scratch).unwrap();
    let mut recipes = DirectoryRecipes::new();
    let control = VerificationControl::unbounded();
    let first = recipes.parent(&child, control).unwrap().unwrap();
    let second = recipes.parent(&child, control).unwrap().unwrap();
    let independent = recipes.parent(&other, control).unwrap().unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&first, &independent));
    assert_eq!(first.canonical_path(), independent.canonical_path());
    assert_eq!(recipes.parents.len(), 2);
    let retained = Arc::downgrade(&child);
    drop(child);
    drop(first);
    drop(second);
    assert!(retained.upgrade().is_some());
    let root = NativeDirectory::open(Path::new("/")).unwrap();
    let retained_root = Arc::downgrade(&root);
    assert!(recipes.parent(&root, control).unwrap().is_none());
    drop(root);
    assert!(retained_root.upgrade().is_some());
    drop(recipes);
    assert!(retained_root.upgrade().is_none());
}

#[test]
fn parent_recipes_keep_child_selection_anchor_and_recheck_root_none_each_time() {
    let scratch = Scratch::created("parent-recipes-relations");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let child = parent.open_child(std::ffi::OsStr::new("child")).unwrap();
    let root = NativeDirectory::open(Path::new("/")).unwrap();
    let mut recipes = DirectoryRecipes::new();
    let control = VerificationControl::unbounded();
    for _ in 0..2 {
        assert!(Arc::ptr_eq(
            &recipes.parent(&child, control).unwrap().unwrap(),
            &parent
        ));
        assert!(recipes.parent(&root, control).unwrap().is_none());
    }
    assert_eq!(queries(&root, false), native_queries(&root));
    assert_eq!(queries(&root, true), native_queries(&root));
    assert_eq!(recipes.parents.len(), 2);
    assert!(
        recipes
            .parents
            .get(&OriginalDirectory(root))
            .unwrap()
            .is_none()
    );
}

#[test]
fn parent_recipes_preserve_original_parent_fresh_selection_and_two_sided_pair_checks() {
    let scratch = Scratch::created("parent-recipes-census");
    let child = NativeDirectory::open(&scratch).unwrap();
    let mut recipes = DirectoryRecipes::new();
    let original = recipes
        .parent(&child, VerificationControl::unbounded())
        .unwrap()
        .unwrap();
    let cancel = CancellationToken::new();
    let fresh_count = Cell::new(0);
    let hook = || fresh_count.set(fresh_count.get() + 1);
    let fresh = child
        .parent_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ))
        .unwrap()
        .unwrap();
    let pair_count = Cell::new(0);
    let hook = || pair_count.set(pair_count.get() + 1);
    graph::verify_roots_controlled(
        [original.as_ref(), fresh.as_ref()],
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    assert_eq!(
        queries(&child, true),
        native_queries(&original) + fresh_count.get() + pair_count.get() + 6
    );
}

#[test]
fn parent_recipes_check_controls_after_every_actual_miss_hit_and_root_query() {
    let scratch = Scratch::created("parent-recipes-controls");
    let child = NativeDirectory::open(&scratch).unwrap();
    let root = NativeDirectory::open(Path::new("/")).unwrap();
    for child in [&child, &root] {
        for reuse in [false, true] {
            for stop in 1..=queries(child, reuse) {
                let mut recipes = DirectoryRecipes::new();
                if reuse {
                    recipes
                        .parent(child, VerificationControl::unbounded())
                        .unwrap();
                }
                let cancel = CancellationToken::new();
                let count = Cell::new(0);
                let hook = || {
                    count.set(count.get() + 1);
                    if count.get() == stop {
                        cancel.cancel();
                    }
                };
                assert!(matches!(
                    recipes.parent(
                        child,
                        VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                    ),
                    Err(PresentPathError::Entry(EntryError::Cancelled))
                ));
                assert_eq!(count.get(), stop);
                assert_eq!(recipes.parents.len(), usize::from(reuse));
            }
        }
    }
}

#[test]
fn parent_recipes_keep_first_and_final_query_deadlines_on_miss_and_hit() {
    let scratch = Scratch::created("parent-recipes-deadlines");
    let child = NativeDirectory::open(&scratch).unwrap();
    let cancel = CancellationToken::new();
    for reuse in [false, true] {
        for stop in [1, queries(&child, reuse)] {
            let mut recipes = DirectoryRecipes::new();
            if reuse {
                recipes
                    .parent(&child, VerificationControl::unbounded())
                    .unwrap();
            }
            let end = Instant::now() + Duration::from_millis(100);
            let count = Cell::new(0);
            let hook = || {
                count.set(count.get() + 1);
                if count.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            assert!(matches!(
                recipes.parent(
                    &child,
                    VerificationControl::with_query_hook(end, &cancel, &hook)
                ),
                Err(PresentPathError::Entry(EntryError::TimedOut))
            ));
            assert_eq!(count.get(), stop);
        }
    }
}

#[test]
fn parent_recipes_refuse_replaced_original_child_and_parent_without_refresh() {
    for replace_child in [false, true] {
        let scratch = Scratch::created("parent-recipes-change");
        fs::create_dir(scratch.join("parent")).unwrap();
        fs::create_dir(scratch.join("parent/child")).unwrap();
        let child = NativeDirectory::open(&scratch.join("parent/child")).unwrap();
        let mut recipes = DirectoryRecipes::new();
        let original = recipes
            .parent(&child, VerificationControl::unbounded())
            .unwrap()
            .unwrap();
        let path = scratch.join(if replace_child {
            "parent/child"
        } else {
            "parent"
        });
        fs::rename(&path, scratch.join("retired")).unwrap();
        fs::create_dir(&path).unwrap();
        if !replace_child {
            fs::create_dir(scratch.join("parent/child")).unwrap();
        }
        assert!(matches!(
            recipes.parent(&child, VerificationControl::unbounded()),
            Err(PresentPathError::Entry(EntryError::Changed))
        ));
        assert!(Arc::ptr_eq(
            recipes
                .parents
                .get(&OriginalDirectory(Arc::clone(&child)))
                .unwrap()
                .as_ref()
                .unwrap(),
            &original
        ));
    }
}

#[test]
fn parent_recipes_preserve_native_error_before_simultaneous_cancellation() {
    let scratch = Scratch::created("parent-recipes-native-error");
    fs::create_dir(scratch.join("child")).unwrap();
    for reuse in [false, true] {
        let child = NativeDirectory::open(&scratch.join("child")).unwrap();
        let mut recipes = DirectoryRecipes::new();
        if reuse {
            recipes
                .parent(&child, VerificationControl::unbounded())
                .unwrap();
        }
        fs::remove_dir(scratch.join("child")).unwrap();
        let cancel = CancellationToken::new();
        let count = Cell::new(0);
        let hook = || {
            count.set(count.get() + 1);
            if count.get()
                == if child.local_directory_opens() == 0 {
                    3
                } else {
                    1
                }
            {
                cancel.cancel();
            }
        };
        assert!(matches!(
            recipes.parent(
                &child,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(PresentPathError::Entry(EntryError::Io(
                io::ErrorKind::NotFound
            )))
        ));
        assert_eq!(
            count.get(),
            if child.local_directory_opens() == 0 {
                3
            } else {
                1
            }
        );
        fs::create_dir(scratch.join("child")).unwrap();
    }
}

#[test]
fn catalog_parent_steps_use_recipe_originals_and_keep_root_fallback() {
    let scratch = Scratch::created("catalog-parent-recipes");
    let child = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let mut selections = CatalogSelections::new(&kernel);
    let control = VerificationControl::unbounded();
    let mut collector = selections.collector(control).unwrap();
    collector.current = Arc::clone(&child);
    selections
        .select_step(&mut collector, NativeComponent::Parent, control)
        .unwrap();
    let original = Arc::clone(&collector.current);
    collector.current = child;
    selections
        .select_step(&mut collector, NativeComponent::Parent, control)
        .unwrap();
    assert!(Arc::ptr_eq(&original, &collector.current));
    collector.current = Arc::clone(&collector.root);
    selections
        .select_step(&mut collector, NativeComponent::Parent, control)
        .unwrap();
    assert!(Arc::ptr_eq(&collector.current, &collector.root));
    assert_eq!(selections.directories.as_ref().unwrap().parents.len(), 2);
}

#[test]
fn pooled_routes_keep_raw_parent_alias_and_departed_directory_obligations() {
    use crate::filesystem::identity::present_path::PresentPath;
    use crate::filesystem::identity::present_path::missing::{MissingPath, MissingPathError};
    use oclank_core::permissions::LiteralCommandSelector;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let scratch = Scratch::created("parent-recipes-raw-route");
    let raw = OsStr::from_bytes(b"dir-\xff");
    fs::create_dir(scratch.join(raw)).unwrap();
    fs::write(scratch.join("program"), b"unread fixture").unwrap();
    fs::set_permissions(scratch.join("program"), fs::Permissions::from_mode(0o111)).unwrap();
    let target = Path::new(raw).join("..");
    symlink(&target, scratch.join("alias")).unwrap();
    symlink(target.join("absent"), scratch.join("broken")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut selections = CatalogSelections::new(&kernel);
    let present_path = scratch.join("alias/program");
    let missing_path = scratch.join("alias/absent/suffix");
    let broken_path = scratch.join("broken");
    let present_literal = LiteralCommandSelector::compile(present_path.to_str().unwrap()).unwrap();
    let missing_literal = LiteralCommandSelector::compile(missing_path.to_str().unwrap()).unwrap();
    let broken_literal = LiteralCommandSelector::compile(broken_path.to_str().unwrap()).unwrap();
    let first = PresentPath::open_in_catalog(present_literal, &mut selections, deadline(), &cancel)
        .unwrap();
    let second =
        PresentPath::open_in_catalog(present_literal, &mut selections, deadline(), &cancel)
            .unwrap();
    assert_eq!(first.canonical_path(), scratch.join("program"));
    assert_eq!(first.graph.links.len(), 1);
    assert_eq!(second.graph.links.len(), 1);
    assert_eq!(selections.directories.as_ref().unwrap().parents.len(), 1);
    let missing =
        MissingPath::open_in_catalog(missing_literal, &mut selections, deadline(), &cancel)
            .unwrap();
    assert_eq!(missing.existing_parent(), scratch.as_ref());
    assert_eq!(missing.missing_name(), "absent");
    assert_eq!(missing.unresolved_suffix(), "suffix");
    assert!(matches!(
        MissingPath::open_in_catalog(broken_literal, &mut selections, deadline(), &cancel),
        Err(MissingPathError::BrokenLink)
    ));
    fs::rename(scratch.join(raw), scratch.join("retired")).unwrap();
    fs::create_dir(scratch.join(raw)).unwrap();
    assert!(first.recheck(deadline(), &cancel).is_err());
    assert!(second.recheck(deadline(), &cancel).is_err());
    assert!(missing.recheck(deadline(), &cancel).is_err());
}
