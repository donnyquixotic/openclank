use std::fs;
use std::io;
use std::os::unix::fs::symlink;

use super::*;
use crate::fixture::Scratch;

enum InnerMarker {
    File,
    Directory,
    Symlink,
    Conflicting,
}

fn ordinary(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join(".git/objects"))?;
    fs::write(root.join(".git/HEAD"), b"head")?;
    fs::write(root.join(".git/config"), b"not evaluated\xff")
}

fn within(root: &Path, path: &Path) -> Result<RepositoryDiscovery, DiscoveryError> {
    let boundary = fs::canonicalize(root).map_err(IdentityError::from)?;
    let invocation = DirectoryIdentity::open(path)?;
    let canonical = PathBuf::from(invocation.recorded_path());
    let parents = canonical
        .ancestors()
        .skip(1)
        .take_while(|path| path.starts_with(&boundary))
        .map(DirectoryIdentity::open);
    RepositoryDiscovery::collect(invocation, parents)
}

#[test]
fn repository_discovery_selects_root_from_deep_invocation_and_keeps_every_ancestor() {
    let fixture = Scratch::created("discovery-ordinary");
    let root = fixture.join("main");
    ordinary(&root).unwrap();
    let deep = root.join("inside/deep");
    fs::create_dir_all(&deep).unwrap();
    let mut selected = within(&fixture, &deep).unwrap();
    let root = DirectoryIdentity::open(&root).unwrap();
    assert_eq!(selected.repository().recorded_path(), root.recorded_path());
    assert_eq!(selected.worktree().recorded_path(), root.recorded_path());
    assert_eq!(
        selected.git().recorded_path(),
        selected.common().recorded_path()
    );
    assert_eq!(selected.ancestor_paths().count(), 4);
    assert_eq!(
        selected.ancestor_paths().next(),
        Some(selected.invocation().recorded_path())
    );
    selected.recheck().unwrap();
    let at_root = within(&fixture, Path::new(root.recorded_path())).unwrap();
    assert_eq!(at_root.ancestor_paths().count(), 2);
}

#[test]
fn repository_discovery_keeps_the_original_invocation_alias_selection() {
    let fixture = Scratch::created("discovery-alias");
    let root = fixture.join("main");
    ordinary(&root).unwrap();
    let alias = fixture.join("alias");
    symlink(&root, &alias).unwrap();
    let mut selected = within(&fixture, &alias).unwrap();
    assert_eq!(
        selected.invocation().recorded_path(),
        selected.worktree().recorded_path()
    );
    fs::remove_file(&alias).unwrap();
    fs::create_dir(&alias).unwrap();
    assert!(selected.recheck().is_err());
}

#[test]
fn repository_discovery_never_falls_back_past_broken_or_conflicting_markers() {
    for kind in [
        InnerMarker::File,
        InnerMarker::Directory,
        InnerMarker::Symlink,
        InnerMarker::Conflicting,
    ] {
        let fixture = Scratch::created("discovery-broken-inner");
        let root = fixture.join("main");
        ordinary(&root).unwrap();
        let inner = root.join("inner");
        fs::create_dir(&inner).unwrap();
        let marker = inner.join(".git");
        match kind {
            InnerMarker::File => fs::write(&marker, b"invalid pointer").unwrap(),
            InnerMarker::Directory => fs::create_dir(&marker).unwrap(),
            InnerMarker::Symlink => symlink("missing", &marker).unwrap(),
            InnerMarker::Conflicting => ordinary(&inner).unwrap(),
        }
        let result = within(&fixture, &inner);
        if matches!(kind, InnerMarker::Conflicting) {
            assert!(matches!(result, Err(DiscoveryError::ScopeConflict)));
        } else {
            assert!(matches!(result, Err(DiscoveryError::Marker(_))));
        }
    }
    let fixture = Scratch::created("discovery-broken-outer");
    let inner = fixture.join("inner");
    ordinary(&inner).unwrap();
    fs::write(fixture.join(".git"), b"invalid outer pointer").unwrap();
    assert!(matches!(
        within(&fixture, &inner),
        Err(DiscoveryError::Marker(_))
    ));
}

#[test]
fn repository_discovery_rechecks_absent_inner_and_outer_markers() {
    let fixture = Scratch::created("discovery-absent-ancestors");
    let root = fixture.join("main");
    ordinary(&root).unwrap();
    let deep = root.join("deep");
    fs::create_dir(&deep).unwrap();
    let mut selected = within(&fixture, &deep).unwrap();
    for path in [deep.join(".git"), fixture.join(".git")] {
        fs::write(&path, b"new marker").unwrap();
        assert!(matches!(
            selected.recheck(),
            Err(DiscoveryError::Marker(MarkerError::Appeared))
        ));
        fs::remove_file(&path).unwrap();
        selected.recheck().unwrap();
    }
}

#[test]
fn repository_discovery_refuses_git_metadata_by_native_components() {
    let fixture = Scratch::created("discovery-inside-git");
    let root = fixture.join("main");
    ordinary(&root).unwrap();
    for path in [root.join(".git"), root.join(".git/objects")] {
        assert!(matches!(
            within(&fixture, &path),
            Err(DiscoveryError::InsideGit)
        ));
    }
    let sibling = root.join(".git-copy");
    fs::create_dir(&sibling).unwrap();
    within(&fixture, &sibling).unwrap().recheck().unwrap();
}

#[test]
fn repository_discovery_requires_supported_nested_linked_scope_agreement() {
    let fixture = Scratch::created("discovery-nested-linked");
    let root = fixture.join("main");
    ordinary(&root).unwrap();
    let worktree = root.join("nested/branch");
    let private = root.join(".git/worktrees/branch");
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(worktree.join("deep")).unwrap();
    fs::write(
        worktree.join(".git"),
        b"gitdir: ../../.git/worktrees/branch",
    )
    .unwrap();
    fs::write(private.join("HEAD"), b"private head").unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(
        private.join("gitdir"),
        worktree.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let result = within(&fixture, &worktree.join("deep"));
    #[cfg(target_os = "linux")]
    {
        let mut selected = result.unwrap();
        let expected_worktree = DirectoryIdentity::open(&worktree).unwrap();
        let expected_repository = DirectoryIdentity::open(&root).unwrap();
        assert_eq!(
            selected.worktree().recorded_path(),
            expected_worktree.recorded_path()
        );
        assert_eq!(
            selected.repository().recorded_path(),
            expected_repository.recorded_path()
        );
        assert_ne!(
            selected.git().recorded_path(),
            selected.common().recorded_path()
        );
        selected.recheck().unwrap();
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(
        result,
        Err(DiscoveryError::Marker(MarkerError::Linked(_)))
    ));
}

#[test]
fn repository_discovery_compares_native_roots_even_when_canonical_strings_match() {
    for replace_repository in [false, true] {
        let fixture = Scratch::created("discovery-simultaneous-roots");
        let root = fixture.join("main");
        ordinary(&root).unwrap();
        let original_directory = DirectoryIdentity::open(&root).unwrap();
        let original_marker = GitMarker::open(&original_directory).unwrap();
        let original = SelectedRoots::new(&marker_roots(&original_marker).unwrap());
        if replace_repository {
            fs::rename(&root, fixture.join("old")).unwrap();
            fs::create_dir(&root).unwrap();
            fs::rename(fixture.join("old/.git"), root.join(".git")).unwrap();
        } else {
            fs::rename(root.join(".git"), root.join("old-git")).unwrap();
            ordinary(&root).unwrap();
        }
        let current_directory = DirectoryIdentity::open(&root).unwrap();
        let current_marker = GitMarker::open(&current_directory).unwrap();
        let current = marker_roots(&current_marker).unwrap();
        assert_eq!(
            original.repository.recorded_path(),
            current.repository.recorded_path()
        );
        assert_eq!(
            original.common.recorded_path(),
            current.common.recorded_path()
        );
        assert!(matches!(
            original.require_shared(&current),
            Err(DiscoveryError::ScopeConflict)
        ));
    }
}

#[test]
fn repository_discovery_propagates_parent_failures_and_refuses_missing_repositories() {
    let fixture = Scratch::created("discovery-parent-errors");
    assert!(matches!(
        within(&fixture, &fixture),
        Err(DiscoveryError::NoRepository)
    ));
    assert!(matches!(
        RepositoryDiscovery::open(&fixture.join("missing")),
        Err(DiscoveryError::Identity(_))
    ));
    ordinary(&fixture).unwrap();
    let invocation = DirectoryIdentity::open(&fixture).unwrap();
    let parents = std::iter::once(Err(IdentityError::Io(
        io::ErrorKind::PermissionDenied.into(),
    )));
    assert!(
        matches!(RepositoryDiscovery::collect(invocation, parents), Err(DiscoveryError::Identity(IdentityError::Io(error))) if error.kind() == io::ErrorKind::PermissionDenied)
    );
}
