use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io::{Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};

use super::*;
use crate::filesystem::identity::protection::ProtectionError;
use crate::fixture::Scratch;

struct Fixture {
    scratch: Scratch,
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
}

impl Fixture {
    fn new() -> Result<Self, BindingLockError> {
        let scratch = Scratch::created("binding-lock");
        for name in ["repository", "worktree", "data"] {
            fs::create_dir(scratch.join(name))?;
            symlink(name, scratch.join(format!("{name}-alias")))?;
        }
        fs::set_permissions(scratch.join("data"), fs::Permissions::from_mode(0o755))?;
        let repository = DirectoryIdentity::open(&scratch.join("repository-alias"))
            .map_err(PrivateFileError::from)?;
        let worktree = DirectoryIdentity::open(&scratch.join("worktree-alias"))
            .map_err(PrivateFileError::from)?;
        Ok(Self {
            scratch,
            repository,
            worktree,
        })
    }

    fn acquire(&self) -> Result<BindingLock, BindingLockError> {
        self.acquire_with(File::try_lock)
    }

    fn acquire_with(
        &self,
        lock: impl FnOnce(&File) -> Result<(), TryLockError>,
    ) -> Result<BindingLock, BindingLockError> {
        BindingLock::acquire_with(
            &self.scratch.join("data-alias"),
            &self.repository,
            &self.worktree,
            InvocationUser::capture(),
            lock,
        )
    }

    fn supported(&self) -> Result<bool, BindingLockError> {
        let directory = File::open(self.scratch.join("data"))?;
        if rustix::fs::fstatfs(&directory)
            .map_err(io::Error::from)?
            .f_type
            == 0xef53
        {
            Ok(true)
        } else {
            assert!(matches!(
                self.acquire(),
                Err(BindingLockError::Directory(PrivateError::Protection(
                    ProtectionError::UnsupportedProtection
                )))
            ));
            Ok(false)
        }
    }

    fn lock_path(&self) -> std::path::PathBuf {
        self.scratch.join("data/bindings/lock")
    }

    fn invalidate(&self, change: &str) -> io::Result<()> {
        let path = self.lock_path();
        match change {
            "name" => {
                fs::rename(&path, path.with_file_name("old"))?;
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                Ok(())
            }
            "missing" => fs::remove_file(path),
            "mode" => fs::set_permissions(path, fs::Permissions::from_mode(0o644)),
            "links" => fs::hard_link(path, self.scratch.join("alias")),
            "bindings" | "worktrees" => {
                let namespace = if change == "bindings" {
                    self.scratch.join("data/bindings")
                } else {
                    self.scratch.join("data/bindings/worktrees")
                };
                fs::set_permissions(namespace, fs::Permissions::from_mode(0o755))
            }
            "data-alias" | "repository-alias" | "worktree-alias" => {
                fs::remove_file(self.scratch.join(change))?;
                fs::create_dir(self.scratch.join(change))
            }
            _ => Err(io::Error::other("unknown fixture change")),
        }
    }
}

#[test]
fn binding_lock_keeps_contents_object_and_name_through_contention_and_release() {
    let fixture = Fixture::new().unwrap();
    if !fixture.supported().unwrap() {
        return;
    }
    let held = fixture.acquire().unwrap();
    let path = fixture.lock_path();
    fs::write(&path, b"opaque\x00\xff original contents").unwrap();
    let original = fs::metadata(&path).unwrap().ino();
    assert!(matches!(fixture.acquire(), Err(BindingLockError::LockBusy)));
    assert_eq!(held.file.file().stream_position().unwrap(), 0);
    assert_eq!(fs::metadata(&path).unwrap().ino(), original);
    held.worktrees().recheck().unwrap();
    held.sync_durable().unwrap();
    drop(held);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    let reused = fixture.acquire().unwrap();
    assert_eq!(reused.file.file().stream_position().unwrap(), 0);
    let mut reader_only = reused.file.file();
    assert!(reader_only.write_all(b"must fail").is_err());
    reused.sync_durable().unwrap();
    drop(reused);
    assert_eq!(fs::metadata(&path).unwrap().ino(), original);
    assert_eq!(fs::read(path).unwrap(), b"opaque\x00\xff original contents");
}

#[test]
fn binding_lock_checks_both_namespaces_before_creating_or_acquiring_a_lock() {
    for namespace in ["bindings", "bindings/worktrees"] {
        for kind in ["shared", "symlink", "file"] {
            let fixture = Fixture::new().unwrap();
            if !fixture.supported().unwrap() {
                return;
            }
            let path = fixture.scratch.join("data").join(namespace);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            if namespace.contains('/') {
                fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            match kind {
                "shared" => {
                    fs::create_dir(&path).unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
                }
                "symlink" => symlink(&fixture.scratch, &path).unwrap(),
                "file" => fs::write(&path, b"preserved").unwrap(),
                _ => unreachable!(),
            }
            let called = Cell::new(false);
            assert!(
                fixture
                    .acquire_with(|_| {
                        called.set(true);
                        Ok(())
                    })
                    .is_err()
            );
            assert!(!called.get());
            assert!(!fixture.lock_path().exists());
            assert!(fs::symlink_metadata(path).is_ok());
        }
    }
}

#[test]
fn binding_lock_refuses_bad_existing_files_before_acquisition_without_repair() {
    for kind in [
        "mode",
        "links",
        "repository-link",
        "worktree-link",
        "symlink",
        "directory",
    ] {
        let fixture = Fixture::new().unwrap();
        if !fixture.supported().unwrap() {
            return;
        }
        drop(fixture.acquire().unwrap());
        let path = fixture.lock_path();
        fs::write(&path, b"original").unwrap();
        match kind {
            "mode" | "links" => fixture.invalidate(kind).unwrap(),
            "repository-link" | "worktree-link" => {
                let root = kind.strip_suffix("-link").unwrap();
                fs::hard_link(&path, fixture.scratch.join(root).join("alias")).unwrap();
            }
            "symlink" => {
                fs::rename(&path, path.with_file_name("original")).unwrap();
                symlink("original", &path).unwrap();
            }
            "directory" => {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            _ => unreachable!(),
        }
        let original = fs::symlink_metadata(&path).unwrap();
        let called = Cell::new(false);
        let result = fixture.acquire_with(|_| {
            called.set(true);
            Ok(())
        });
        if matches!(kind, "links" | "repository-link" | "worktree-link") {
            assert!(matches!(
                result,
                Err(BindingLockError::File(PrivateFileError::Private(
                    PrivateError::Protection(ProtectionError::MultipleLinks)
                )))
            ));
        } else {
            assert!(result.is_err());
        }
        assert!(!called.get());
        let after = fs::symlink_metadata(&path).unwrap();
        assert_eq!(
            (after.ino(), after.mode()),
            (original.ino(), original.mode())
        );
        if kind != "directory" {
            assert_eq!(fs::read(path).unwrap(), b"original");
        }
    }
}

#[test]
fn binding_lock_rechecks_changes_before_and_after_native_acquisition_and_at_use() {
    for change in [
        "name",
        "missing",
        "mode",
        "links",
        "bindings",
        "worktrees",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        for point in ["preconditions", "before-lock", "after-lock", "use"] {
            let fixture = Fixture::new().unwrap();
            if !fixture.supported().unwrap() {
                return;
            }
            if point == "preconditions" {
                let selected = fixture.acquire().unwrap();
                selected.file.file().unlock().unwrap();
                fixture.invalidate(change).unwrap();
                let called = Cell::new(false);
                assert!(
                    selected
                        .lock_with(|_| {
                            called.set(true);
                            Ok(())
                        })
                        .is_err()
                );
                assert!(!called.get(), "{change}");
                continue;
            }
            let result = fixture.acquire_with(|file| {
                if point == "before-lock" {
                    fixture.invalidate(change).map_err(TryLockError::Error)?;
                }
                file.try_lock()?;
                if point == "after-lock" {
                    fixture.invalidate(change).map_err(TryLockError::Error)?;
                }
                Ok(())
            });
            if point == "use" {
                let held = result.unwrap();
                fixture.invalidate(change).unwrap();
                assert!(held.recheck().is_err(), "{change}");
                let called = Cell::new(false);
                assert!(
                    held.sync_with(
                        |_| {
                            called.set(true);
                            Ok(())
                        },
                        |_| unreachable!(),
                    )
                    .is_err()
                );
                assert!(!called.get());
            } else {
                assert!(result.is_err(), "{change} {point}");
            }
        }
    }
}

#[test]
fn binding_lock_retains_native_lock_failure_precedence() {
    let fixture = Fixture::new().unwrap();
    if !fixture.supported().unwrap() {
        return;
    }
    let result = fixture.acquire_with(|_| {
        fixture.invalidate("mode").map_err(TryLockError::Error)?;
        Err(TryLockError::Error(io::Error::from_raw_os_error(5)))
    });
    assert!(matches!(result, Err(BindingLockError::Io(error)) if error.raw_os_error() == Some(5)));
    assert_eq!(
        fs::metadata(fixture.lock_path()).unwrap().mode() & 0o777,
        0o644
    );
}

mod durability;
mod paths;

mod frame;
