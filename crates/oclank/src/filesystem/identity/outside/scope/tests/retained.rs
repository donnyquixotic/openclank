use std::cell::{Cell, RefCell};
use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

#[test]
fn binding_scope_visits_invocation_and_every_physical_ancestor_inclusively() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let discovery = fixture.discover("deep/inside").unwrap();
    let expected: Vec<_> = Path::new(discovery.invocation().recorded_path())
        .ancestors()
        .take_while(|path| path.starts_with(&fixture.scratch))
        .map(Path::to_path_buf)
        .collect();
    let lock = fixture.lock(&discovery).unwrap();
    let visited = RefCell::new(Vec::new());
    let mut scope = BindingScope::select_with(&lock, discovery, |lock, directory| {
        visited
            .borrow_mut()
            .push(PathBuf::from(directory.recorded_path()));
        StoredAssociation::open(lock, directory)
    })
    .unwrap();
    assert_eq!(*visited.borrow(), expected);
    assert!(!scope.is_established().unwrap());
    assert_eq!(
        scope.binding().unwrap().worktree(),
        fixture.main.to_str().unwrap()
    );
    let synchronized = Cell::new(false);
    scope
        .sync_with(
            |_| unreachable!(),
            |lock| {
                synchronized.set(true);
                lock.sync_durable()
            },
        )
        .unwrap();
    assert!(synchronized.get());
    drop(scope);
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut scope = BindingScope::select(&lock, fixture.discover(".").unwrap()).unwrap();
    assert!(scope.is_established().unwrap());
    scope.sync_durable().unwrap();
    drop(scope);
    fixture.linked().unwrap();
    let called = Cell::new(false);
    let result = BindingScope::select_with(&lock, fixture.discover("branch").unwrap(), |_, _| {
        called.set(true);
        unreachable!()
    });
    assert!(matches!(
        result,
        Err(ScopeError::Lock(BindingLockError::WrongRoots))
    ));
    assert!(!called.get());
    let result = BindingScope::select_with(&lock, fixture.discover(".").unwrap(), |_, _| {
        fs::set_permissions(
            fixture.scratch.join("data/bindings/lock"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        Err(AssociationError::Lock(BindingLockError::Io(
            io::Error::from_raw_os_error(5),
        )))
    });
    assert!(
        matches!(result,Err(ScopeError::Association(AssociationError::Lock(BindingLockError::Io(error)))) if error.raw_os_error()==Some(5))
    );
}

#[test]
fn binding_scope_accepts_nested_linked_worktree_and_shared_outer_association() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let branch = fixture.linked().unwrap();
    let discovery = fixture.discover("branch/deep").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &fixture.ordinary().unwrap()).unwrap();
    let mut unestablished =
        BindingScope::select(&lock, fixture.discover("branch").unwrap()).unwrap();
    assert!(!unestablished.is_established().unwrap());
    unestablished.sync_durable().unwrap();
    drop(unestablished);
    store(&lock, &branch).unwrap();
    for relative in ["branch", "branch/deep"] {
        let mut scope = BindingScope::select(&lock, fixture.discover(relative).unwrap()).unwrap();
        assert!(scope.is_established().unwrap());
        assert_eq!(scope.binding().unwrap(), &branch);
        assert_eq!(
            scope.binding().unwrap().worktree(),
            fixture.main.join("branch").to_str().unwrap()
        );
        assert_eq!(
            scope.binding().unwrap().git().git_dir(),
            fixture.main.join(".git/worktrees/branch").to_str().unwrap()
        );
        scope.sync_durable().unwrap();
    }
}

#[test]
fn binding_scope_refuses_conflicts_at_invocation_worktree_and_higher_ancestors() {
    for position in ["invocation", "worktree", "ancestor"] {
        for member in ["repository", "common_dir"] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let discovery = fixture.discover("deep/inside").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let directory = match position {
                "invocation" => fixture.main.join("deep/inside"),
                "worktree" => fixture.main.clone(),
                _ => fixture.scratch.as_ref().to_path_buf(),
            };
            let binding = change(
                &fixture.ordinary().unwrap(),
                "worktree",
                directory.to_str().unwrap(),
            )
            .unwrap();
            store(&lock, &change(&binding, member, "/different").unwrap()).unwrap();
            assert!(
                matches!(
                    BindingScope::select(&lock, discovery),
                    Err(ScopeError::ScopeConflict)
                ),
                "{position} {member}"
            );
        }
    }
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(
        &lock,
        &change(&fixture.ordinary().unwrap(), "git_dir", "/different").unwrap(),
    )
    .unwrap();
    assert!(matches!(
        BindingScope::select(&lock, discovery),
        Err(ScopeError::Association(AssociationError::InvalidBinding))
    ));
    fs::write(path(&lock, &fixture.ordinary().unwrap()), b"broken").unwrap();
    assert!(matches!(
        BindingScope::select(&lock, fixture.discover(".").unwrap()),
        Err(ScopeError::Association(_))
    ));
}

#[test]
fn binding_scope_retains_original_present_absent_marker_alias_and_lock_evidence() {
    for modification in ["bytes", "appeared", "marker", "alias", "lock"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let alias = fixture.scratch.join("invocation");
        symlink(fixture.main.join("deep/inside"), &alias).unwrap();
        let discovery = RepositoryDiscovery::within_fixture(&alias, &fixture.scratch).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let ordinary = fixture.ordinary().unwrap();
        store(&lock, &ordinary).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        match modification {
            "bytes" => {
                let file = path(&lock, &ordinary);
                let mut bytes = fs::read(&file).unwrap();
                bytes.push(b' ');
                fs::write(file, bytes).unwrap();
            }
            "appeared" => store(
                &lock,
                &change(
                    &ordinary,
                    "worktree",
                    fixture.main.join("deep/inside").to_str().unwrap(),
                )
                .unwrap(),
            )
            .unwrap(),
            "marker" => fs::write(fixture.main.join("deep/.git"), b"new marker").unwrap(),
            "alias" => {
                fs::remove_file(&alias).unwrap();
                fs::create_dir(&alias).unwrap();
            }
            "lock" => fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        assert!(scope.binding().is_err(), "{modification}");
        assert!(scope.is_established().is_err(), "{modification}");
        let called = Cell::new(false);
        assert!(
            scope
                .sync_with(
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                    |_| unreachable!()
                )
                .is_err()
        );
        assert!(!called.get());
    }
}

#[test]
fn binding_scope_rechecks_earlier_evidence_after_the_final_ancestor_lookup() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let discovery = fixture.discover("deep/inside").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let ordinary = fixture.ordinary().unwrap();
    store(&lock, &ordinary).unwrap();
    let boundary = fs::canonicalize(&fixture.scratch).unwrap();
    let called = Cell::new(false);
    let result = BindingScope::select_with(&lock, discovery, |lock, directory| {
        let selected = StoredAssociation::open(lock, directory)?;
        if Path::new(directory.recorded_path()) == boundary {
            called.set(true);
            let file = path(lock, &ordinary);
            let mut bytes = fs::read(&file).unwrap();
            bytes.push(b' ');
            fs::write(file, bytes).unwrap();
        }
        Ok(selected)
    });
    assert!(called.get());
    assert!(result.is_err());
}

#[test]
fn binding_scope_never_falls_back_past_an_established_inner_root_with_a_deleted_marker() {
    for relative in ["branch", "branch/deep"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let branch = fixture.linked().unwrap();
        let lock = fixture.lock(&fixture.discover("branch").unwrap()).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        store(&lock, &branch).unwrap();
        drop(lock);
        let marker = fixture.main.join("branch/.git");
        let original = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        let discovery = fixture.discover(relative).unwrap();
        assert_eq!(
            discovery.worktree().recorded_path(),
            fixture.main.to_str().unwrap()
        );
        let lock = fixture.lock(&discovery).unwrap();
        assert!(matches!(
            BindingScope::select(&lock, discovery),
            Err(ScopeError::MissingEstablishedLayout)
        ));
        drop(lock);
        fs::write(&marker, original).unwrap();
        let discovery = fixture.discover(relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut restored = BindingScope::select(&lock, discovery).unwrap();
        assert_eq!(restored.binding().unwrap(), &branch);
        assert!(restored.is_established().unwrap());
    }
}
