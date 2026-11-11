use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::fixture::Scratch;

struct Fixture {
    scratch: Scratch,
    discovery: RepositoryDiscovery,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let scratch = Scratch::created("context-origins");
        let repository = scratch.join("main");
        let worktree = scratch.join("branch");
        let private = repository.join(".git/worktrees/branch");
        fs::create_dir_all(repository.join(".git/objects"))?;
        fs::create_dir_all(&private)?;
        fs::create_dir(&worktree)?;
        fs::write(repository.join(".git/HEAD"), b"main head")?;
        fs::write(repository.join(".git/config"), b"not evaluated")?;
        fs::write(
            worktree.join(".git"),
            b"gitdir: ../main/.git/worktrees/branch",
        )?;
        fs::write(private.join("HEAD"), b"branch head")?;
        fs::write(private.join("commondir"), b"../..")?;
        fs::write(
            private.join("gitdir"),
            worktree.join(".git").as_os_str().as_encoded_bytes(),
        )?;
        symlink("main", scratch.join("main-alias"))?;
        symlink("branch", scratch.join("branch-alias"))?;
        let discovery =
            RepositoryDiscovery::within_fixture(&scratch.join("branch-alias"), &scratch)?;
        Ok(Self { scratch, discovery })
    }
}

#[test]
fn context_origins_keep_actual_native_roots_after_discovery() {
    let fixture = Fixture::new().unwrap();
    let name = OsString::from_vec(b"data-\xff".to_vec());
    let data = fixture.scratch.join(name);
    fs::create_dir(&data).unwrap();
    let origins = ContextOrigins::open(&fixture.discovery, &data).unwrap();
    assert!(Arc::ptr_eq(
        origins.repository(),
        fixture.discovery.repository()
    ));
    assert!(Arc::ptr_eq(
        origins.worktree(),
        fixture.discovery.worktree()
    ));
    assert_eq!(origins.data().canonical_path(), data);
    assert!(origins.data().canonical_path().to_str().is_none());
    drop(fixture.discovery);
    origins.recheck().unwrap();
}

#[test]
fn context_origins_do_not_substitute_another_data_or_configuration_directory() {
    let fixture = Fixture::new().unwrap();
    for name in ["data", "override", "config"] {
        fs::create_dir(fixture.scratch.join(name)).unwrap();
    }
    symlink("override", fixture.scratch.join("selected-data")).unwrap();
    let origins =
        ContextOrigins::open(&fixture.discovery, &fixture.scratch.join("selected-data")).unwrap();
    assert_eq!(
        origins.data().canonical_path(),
        fixture.scratch.join("override")
    );
    fs::remove_dir(fixture.scratch.join("data")).unwrap();
    fs::remove_dir(fixture.scratch.join("config")).unwrap();
    origins.recheck().unwrap();
    fs::remove_file(fixture.scratch.join("selected-data")).unwrap();
    symlink("main", fixture.scratch.join("selected-data")).unwrap();
    assert!(origins.recheck().is_err());
}

#[test]
fn context_origins_recheck_each_original_root_without_adopting_replacements() {
    for name in ["main", "branch", "data"] {
        let fixture = Fixture::new().unwrap();
        fs::create_dir(fixture.scratch.join("data")).unwrap();
        let origins =
            ContextOrigins::open(&fixture.discovery, &fixture.scratch.join("data")).unwrap();
        fs::rename(fixture.scratch.join(name), fixture.scratch.join("original")).unwrap();
        fs::create_dir(fixture.scratch.join(name)).unwrap();
        assert!(origins.recheck().is_err(), "{name}");
    }
}

#[test]
fn context_origins_keep_an_ancestor_data_root_without_a_contextual_verdict() {
    let fixture = Fixture::new().unwrap();
    let origins = ContextOrigins::open(&fixture.discovery, &fixture.scratch).unwrap();
    assert_eq!(origins.data().canonical_path(), fixture.scratch.as_ref());
    origins.recheck().unwrap();
    assert!(
        origins
            .worktree()
            .recorded_path()
            .starts_with(origins.data().canonical_path().to_str().unwrap())
    );
}

#[test]
fn direct_origins_keep_actual_data_and_refuse_repository_containment() {
    let f = Fixture::new().unwrap();
    let data = f.scratch.join("direct-data");
    fs::create_dir(&data).unwrap();
    symlink("direct-data", f.scratch.join("data-alias")).unwrap();
    let origins = ContextOrigins::open(&f.discovery, &f.scratch.join("data-alias")).unwrap();
    assert!(Arc::ptr_eq(origins.repository(), f.discovery.repository()));
    assert!(Arc::ptr_eq(origins.worktree(), f.discovery.worktree()));
    assert_eq!(origins.data().canonical_path(), data);
    assert!(!data.join("bindings").exists());
    for root in [f.discovery.repository(), f.discovery.worktree()] {
        assert!(matches!(
            ContextOrigins::open(&f.discovery, Path::new(root.recorded_path())),
            Err(OutsideError::InsideRepository)
        ));
    }
    fs::remove_file(f.scratch.join("data-alias")).unwrap();
    symlink("main", f.scratch.join("data-alias")).unwrap();
    assert!(origins.recheck().is_err());
}

mod graph;
