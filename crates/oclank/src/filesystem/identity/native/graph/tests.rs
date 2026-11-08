use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;

fn frame<'observations>(
    roots: impl IntoIterator<Item = &'observations NativeDirectory>,
) -> Result<CheckFrame<'observations>, VerificationError> {
    Ok(CheckFrame {
        graph: DirectoryGraph::collect(roots)?,
        control: VerificationControl::unbounded(),
        owner: PhantomData,
    })
}

#[test]
fn native_graph_deep_original_selections_have_two_linear_sweeps_and_separate_setup_counts() {
    for depth in [1_u64, 8, 64] {
        let scratch = Scratch::created("native-graph-depth");
        let setup = OpenCountScope::start().unwrap();
        let mut leaf = NativeDirectory::open(&scratch).unwrap();
        for _ in 1..depth {
            fs::create_dir(leaf.canonical_path().join("d")).unwrap();
            leaf = leaf.open_child(std::ffi::OsStr::new("d")).unwrap();
        }
        let setup_count = setup.finish().unwrap();
        let scope = OpenCountScope::start().unwrap();
        leaf.recheck().unwrap();
        assert_eq!(
            scope.finish().unwrap(),
            2 * leaf.local_directory_opens() * depth
        );
        assert!(setup_count >= 2 * depth);
    }
}

#[test]
fn native_graph_shares_exact_dependencies_but_keeps_separate_selections_of_one_object() {
    let scratch = Scratch::created("native-graph-sharing");
    fs::create_dir(scratch.join("a")).unwrap();
    fs::create_dir(scratch.join("b")).unwrap();
    let root = NativeDirectory::open(&scratch).unwrap();
    let a = root.open_child(std::ffi::OsStr::new("a")).unwrap();
    let b = root.open_child(std::ffi::OsStr::new("b")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    frame([a.as_ref(), b.as_ref(), a.as_ref()])
        .unwrap()
        .run(|checked| {
            checked.require(&root)?;
            checked.require(&a)?;
            checked.require(&b)
        })
        .unwrap();
    assert_eq!(
        scope.finish().unwrap(),
        6 * u64::try_from(super::super::fixture_local_opens()).unwrap()
    );
    let other_root = NativeDirectory::open(&scratch).unwrap();
    assert!(super::super::super::same_directory(root.directory(), other_root.directory()).unwrap());
    let scope = OpenCountScope::start().unwrap();
    frame([root.as_ref(), other_root.as_ref()])
        .unwrap()
        .run(|checked| checked.require(&other_root))
        .unwrap();
    assert_eq!(scope.finish().unwrap(), 4 * root.local_directory_opens());
    assert!(matches!(
        frame([root.as_ref()])
            .unwrap()
            .run(|checked| checked.require(&other_root)),
        Err(IdentityError::Verification(
            VerificationError::MissingDependency
        ))
    ));
}

#[test]
fn native_graph_closing_refuses_changed_original_ambient_alias_and_child_selection() {
    for change_anchor in [false, true] {
        let scratch = Scratch::created("native-graph-closing");
        fs::create_dir(scratch.join("original")).unwrap();
        fs::create_dir(scratch.join("original/child")).unwrap();
        fs::create_dir(scratch.join("other")).unwrap();
        symlink("original", scratch.join("alias")).unwrap();
        let root = NativeDirectory::open(&scratch.join("alias")).unwrap();
        let child = root.open_child(std::ffi::OsStr::new("child")).unwrap();
        let result = frame([child.as_ref()]).unwrap().run(|checked| {
            checked.require(&child)?;
            if change_anchor {
                fs::remove_file(scratch.join("alias")).unwrap();
                symlink("other", scratch.join("alias")).unwrap();
            } else {
                fs::rename(
                    scratch.join("original/child"),
                    scratch.join("original/moved"),
                )
                .unwrap();
                fs::create_dir(scratch.join("original/child")).unwrap();
            }
            Ok(7)
        });
        assert!(matches!(result, Err(IdentityError::Changed)));
    }
}

#[test]
fn native_graph_parent_selection_keeps_its_original_child_dependency() {
    let scratch = Scratch::created("native-graph-parent");
    fs::create_dir(scratch.join("child")).unwrap();
    let child = NativeDirectory::open(&scratch.join("child")).unwrap();
    let parent = child.parent().unwrap().unwrap();
    let result = frame([parent.as_ref()]).unwrap().run(|checked| {
        checked.require(&child)?;
        fs::rename(scratch.join("child"), scratch.join("moved")).unwrap();
        fs::create_dir(scratch.join("child")).unwrap();
        Ok(())
    });
    assert!(matches!(result, Err(IdentityError::Changed)));
}

#[test]
fn native_graph_failure_stops_at_first_cause_and_releases_no_leaf_result() {
    let scratch = Scratch::created("native-graph-errors");
    fs::create_dir(scratch.join("original")).unwrap();
    symlink("original", scratch.join("alias")).unwrap();
    let root = NativeDirectory::open(&scratch.join("alias")).unwrap();
    let called = Cell::new(false);
    fs::remove_file(scratch.join("alias")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let result = frame([root.as_ref()]).unwrap().run(|_| {
        called.set(true);
        Ok(())
    });
    assert!(
        matches!(result, Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(!called.get());
    assert_eq!(
        scope.finish().unwrap(),
        u64::from(root.local_directory_opens() != 0)
    );
    symlink("original", scratch.join("alias")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let result = frame([root.as_ref()])
        .unwrap()
        .run::<(), IdentityError>(|_| Err(io::Error::from(io::ErrorKind::PermissionDenied).into()));
    assert!(
        matches!(result, Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens());
    let scope = OpenCountScope::start().unwrap();
    let result = frame([root.as_ref()]).unwrap().run(|_| {
        fs::remove_file(scratch.join("alias")).unwrap();
        Ok(7)
    });
    assert!(
        matches!(result, Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(
        scope.finish().unwrap(),
        root.local_directory_opens() + u64::from(root.local_directory_opens() != 0)
    );
}

#[test]
fn native_graph_cycle_detection_rejects_only_selection_dependencies() {
    let scratch = Scratch::created("native-graph-cycle");
    let a = NativeDirectory::open(&scratch).unwrap();
    let b = NativeDirectory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let result = DirectoryGraph::collect_with([a.as_ref()], |directory| {
        if std::ptr::eq(directory, a.as_ref()) {
            Some(b.as_ref())
        } else {
            Some(a.as_ref())
        }
    });
    assert!(matches!(result, Err(VerificationError::Cycle)));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn native_graph_each_public_check_requeries_and_generic_identity_allows_unrelated_entries() {
    let scratch = Scratch::created("native-graph-fresh");
    let root = NativeDirectory::open(&scratch).unwrap();
    for name in ["first", "second"] {
        fs::write(scratch.join(name), b"unrelated entry").unwrap();
        let scope = OpenCountScope::start().unwrap();
        root.recheck().unwrap();
        assert_eq!(scope.finish().unwrap(), 2 * root.local_directory_opens());
    }
}

#[test]
fn native_graph_queries_original_dependencies_in_opening_and_reverse_closing_order() {
    let scratch = Scratch::created("native-graph-order");
    fs::create_dir(scratch.join("a")).unwrap();
    fs::create_dir(scratch.join("b")).unwrap();
    let root = NativeDirectory::open(&scratch).unwrap();
    let a = root.open_child(std::ffi::OsStr::new("a")).unwrap();
    let b = root.open_child(std::ffi::OsStr::new("b")).unwrap();
    let mut queries = Vec::new();
    frame([a.as_ref(), b.as_ref()])
        .unwrap()
        .run_with(
            |checked| checked.require(&b),
            |directory, control| {
                directory.check_local(control)?;
                queries.push(std::ptr::from_ref(directory));
                Ok(())
            },
        )
        .unwrap();
    let root = std::ptr::from_ref(root.as_ref());
    let a = std::ptr::from_ref(a.as_ref());
    let b = std::ptr::from_ref(b.as_ref());
    assert_eq!(queries, [root, a, b, b, a, root]);
}

mod attribution;
