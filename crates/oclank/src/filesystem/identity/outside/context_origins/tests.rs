use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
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

    fn acquire(&self, path: &Path) -> Result<Option<BindingLock>, BindingLockError> {
        let result = BindingLock::acquire(
            path,
            self.discovery.repository(),
            self.discovery.worktree(),
            InvocationUser::capture(),
        );
        match result {
            Ok(lock) => Ok(Some(lock)),
            Err(BindingLockError::Directory(PrivateError::Protection(
                ProtectionError::UnsupportedProtection,
            ))) if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[test]
fn context_origins_keep_actual_native_roots_after_discovery_and_lock_release() {
    let fixture = Fixture::new().unwrap();
    let name = OsString::from_vec(b"data-\xff".to_vec());
    let data = fixture.scratch.join(name);
    let Some(lock) = fixture.acquire(&data).unwrap() else {
        return;
    };
    let origins = ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
    assert!(Arc::ptr_eq(
        origins.repository(),
        fixture.discovery.repository()
    ));
    assert!(Arc::ptr_eq(
        origins.worktree(),
        fixture.discovery.worktree()
    ));
    assert!(Arc::ptr_eq(origins.data(), &lock.data().native));
    assert_eq!(origins.data().canonical_path(), data);
    assert!(origins.data().canonical_path().to_str().is_none());
    let repository = Arc::clone(fixture.discovery.repository());
    let worktree = Arc::clone(fixture.discovery.worktree());
    drop(lock);
    drop(fixture.discovery);
    origins.recheck().unwrap();
    let reacquired =
        BindingLock::acquire(&data, &repository, &worktree, InvocationUser::capture()).unwrap();
    origins.recheck().unwrap();
    drop(reacquired);
}

#[test]
fn context_origins_do_not_substitute_another_data_or_configuration_directory() {
    let fixture = Fixture::new().unwrap();
    for name in ["data", "override", "config"] {
        fs::create_dir(fixture.scratch.join(name)).unwrap();
    }
    symlink("override", fixture.scratch.join("selected-data")).unwrap();
    let Some(lock) = fixture
        .acquire(&fixture.scratch.join("selected-data"))
        .unwrap()
    else {
        return;
    };
    let origins = ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
    drop(lock);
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
fn context_origins_refuse_rediscovered_or_different_root_selections() {
    let fixture = Fixture::new().unwrap();
    let Some(lock) = fixture.acquire(&fixture.scratch.join("data")).unwrap() else {
        return;
    };
    let fresh = RepositoryDiscovery::within_fixture(
        &fixture.scratch.join("branch-alias"),
        &fixture.scratch,
    )
    .unwrap();
    assert!(matches!(
        ContextOrigins::retain(&fresh, &lock),
        Err(BindingLockError::WrongRoots)
    ));
    let other =
        RepositoryDiscovery::within_fixture(&fixture.scratch.join("main-alias"), &fixture.scratch)
            .unwrap();
    assert!(matches!(
        ContextOrigins::retain(&other, &lock),
        Err(BindingLockError::WrongRoots)
    ));
    ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
    drop(lock);
    for replace_repository in [false, true] {
        let fresh = DirectoryIdentity::open(Path::new(if replace_repository {
            fixture.discovery.repository().recorded_path()
        } else {
            fixture.discovery.worktree().recorded_path()
        }))
        .unwrap();
        let (repository, worktree) = if replace_repository {
            (&fresh, fixture.discovery.worktree())
        } else {
            (fixture.discovery.repository(), &fresh)
        };
        let lock = BindingLock::acquire(
            &fixture.scratch.join("data"),
            repository,
            worktree,
            InvocationUser::capture(),
        )
        .unwrap();
        assert!(matches!(
            ContextOrigins::retain(&fixture.discovery, &lock),
            Err(BindingLockError::WrongRoots)
        ));
    }
    let lock = BindingLock::acquire(
        &fixture.scratch.join("data"),
        other.repository(),
        other.worktree(),
        InvocationUser::capture(),
    )
    .unwrap();
    let ordinary = ContextOrigins::retain(&other, &lock).unwrap();
    assert!(Arc::ptr_eq(ordinary.repository(), ordinary.worktree()));
    drop(lock);
    fs::remove_file(fixture.scratch.join("main-alias")).unwrap();
    symlink("branch", fixture.scratch.join("main-alias")).unwrap();
    assert!(ordinary.recheck().is_err());
}

#[test]
fn context_origins_recheck_each_original_root_without_adopting_replacements() {
    for name in ["main", "branch", "data"] {
        let fixture = Fixture::new().unwrap();
        let Some(lock) = fixture.acquire(&fixture.scratch.join("data")).unwrap() else {
            return;
        };
        let origins = ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
        fs::rename(fixture.scratch.join(name), fixture.scratch.join("original")).unwrap();
        fs::create_dir(fixture.scratch.join(name)).unwrap();
        assert!(origins.recheck().is_err(), "{name}");
        assert!(
            ContextOrigins::retain(&fixture.discovery, &lock).is_err(),
            "{name}"
        );
        drop(lock);
        assert!(origins.recheck().is_err(), "{name}");
    }
}

#[test]
fn context_origins_retain_an_ancestor_data_root_without_a_contextual_verdict() {
    let fixture = Fixture::new().unwrap();
    let Some(lock) = fixture.acquire(&fixture.scratch).unwrap() else {
        return;
    };
    let origins = ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
    assert_eq!(origins.data().canonical_path(), fixture.scratch.as_ref());
    drop(lock);
    origins.recheck().unwrap();
    assert!(
        origins
            .worktree()
            .recorded_path()
            .starts_with(origins.data().canonical_path().to_str().unwrap())
    );
}

#[test]
fn context_origins_metadata_does_not_lease_the_binding_or_private_source_proof() {
    let fixture = Fixture::new().unwrap();
    let Some(lock) = fixture.acquire(&fixture.scratch.join("data")).unwrap() else {
        return;
    };
    let origins = ContextOrigins::retain(&fixture.discovery, &lock).unwrap();
    let path = fixture.scratch.join("data/bindings/lock");
    assert!(matches!(
        BindingLock::acquire(
            &fixture.scratch.join("data"),
            fixture.discovery.repository(),
            fixture.discovery.worktree(),
            InvocationUser::capture()
        ),
        Err(BindingLockError::LockBusy)
    ));
    fs::rename(&path, path.with_file_name("old-lock")).unwrap();
    assert!(lock.recheck().is_err());
    assert!(ContextOrigins::retain(&fixture.discovery, &lock).is_err());
    origins.recheck().unwrap();
    drop(lock);
    let next = fixture
        .acquire(&fixture.scratch.join("data"))
        .unwrap()
        .unwrap();
    origins.recheck().unwrap();
    assert!(ContextOrigins::retain(&fixture.discovery, &next).is_ok());
}

mod graph;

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
