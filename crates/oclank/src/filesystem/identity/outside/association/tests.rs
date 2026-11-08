use std::cell::Cell;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;
use oclank_core::record::GitDirectories;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    scratch: Scratch,
    lock: BindingLock,
    worktree: Arc<DirectoryIdentity>,
    binding: RepositoryBinding,
}

impl Fixture {
    fn new() -> TestResult<Option<Self>> {
        let scratch = Scratch::created("association-lookup");
        for name in ["repository", "worktree", "data"] {
            fs::create_dir(scratch.join(name))?;
            symlink(name, scratch.join(format!("{name}-alias")))?;
        }
        let repository = DirectoryIdentity::open(&scratch.join("repository-alias"))?;
        let worktree = DirectoryIdentity::open(&scratch.join("worktree-alias"))?;
        let lock_worktree = DirectoryIdentity::open(&scratch.join("worktree"))?;
        let acquired = BindingLock::acquire(
            &scratch.join("data-alias"),
            &repository,
            &lock_worktree,
            InvocationUser::capture(),
        );
        let kind = rustix::fs::fstatfs(File::open(scratch.join("data"))?)?.f_type;
        let lock = match acquired {
            Err(BindingLockError::Directory(PrivateError::Protection(
                ProtectionError::UnsupportedProtection,
            ))) if kind != 0xef53 => return Ok(None),
            result => result?,
        };
        let git = format!("{}/.git", repository.recorded_path());
        let binding = RepositoryBinding::new(
            repository.recorded_path().to_owned(),
            worktree.recorded_path().to_owned(),
            GitDirectories::new(git.clone(), git)?,
        )?;
        Ok(Some(Self {
            scratch,
            lock,
            worktree,
            binding,
        }))
    }

    fn filename(&self) -> String {
        format!("{}.json", self.binding.worktree_key().as_str())
    }

    fn path(&self) -> PathBuf {
        self.lock
            .worktrees()
            .outside()
            .canonical_path()
            .join(self.filename())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> TestResult<()> {
        let file = PrivateFile::create_new(self.lock.worktrees(), OsStr::new(name))?;
        let mut writer = file.file();
        writer.write_all(bytes)?;
        Ok(())
    }

    fn seed(&self) -> TestResult<()> {
        self.write(&self.filename(), &serde_json::to_vec(&self.binding)?)
    }

    fn invalidate(&self, change: &str) -> io::Result<()> {
        let lock = self.scratch.join("data/bindings/lock");
        match change {
            "lock-mode" => fs::set_permissions(lock, fs::Permissions::from_mode(0o644)),
            "lock-links" => fs::hard_link(lock, self.scratch.join("lock-alias")),
            "lock-name" => {
                fs::rename(&lock, lock.with_file_name("original-lock"))?;
                fs::write(lock, b"")
            }
            "namespace" => fs::set_permissions(
                self.lock.worktrees().outside().canonical_path(),
                fs::Permissions::from_mode(0o755),
            ),
            "worktree-alias" | "data-alias" => {
                fs::remove_file(self.scratch.join(change))?;
                fs::create_dir(self.scratch.join(change))
            }
            "bytes" => {
                let mut bytes = fs::read(self.path())?;
                bytes[0] = b'[';
                fs::write(self.path(), bytes)
            }
            "object" => {
                let path = self.path();
                fs::rename(&path, path.with_extension("old"))?;
                fs::copy(path.with_extension("old"), path)?;
                Ok(())
            }
            _ => Err(io::Error::other("unknown fixture change")),
        }
    }
}

#[test]
fn stored_association_selects_the_full_key_and_requires_every_tuple_member_without_rewriting() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let bytes = format!(" \n{}\n ", serde_json::to_string(&fixture.binding).unwrap()).into_bytes();
    fixture.write(&fixture.filename(), &bytes).unwrap();
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o400)).unwrap();
    let original = fs::metadata(fixture.path()).unwrap().ino();
    let worktree = Arc::clone(&fixture.worktree);
    let mut selected = StoredAssociation::open(&fixture.lock, &worktree)
        .unwrap()
        .unwrap();
    drop(worktree);
    assert_eq!(selected.binding().unwrap(), &fixture.binding);
    selected.require_match(&fixture.binding).unwrap();
    for member in ["repository", "worktree", "git_dir", "common_dir"] {
        let mut candidate = serde_json::to_value(&fixture.binding).unwrap();
        if member.ends_with("dir") {
            candidate["git"][member] = serde_json::json!("/different");
        } else {
            candidate[member] = serde_json::json!("/different");
        }
        let candidate =
            RepositoryBinding::decode(&serde_json::to_vec(&candidate).unwrap()).unwrap();
        assert!(
            matches!(
                selected.require_match(&candidate),
                Err(AssociationError::InvalidBinding)
            ),
            "{member}"
        );
    }
    selected.sync_durable().unwrap();
    assert_eq!(fs::read(fixture.path()).unwrap(), bytes);
    assert_eq!(fs::metadata(fixture.path()).unwrap().ino(), original);
}

#[test]
fn stored_association_rejects_wrong_worktree_and_does_not_select_alternative_filenames() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let key = fixture.binding.worktree_key();
    let bytes = serde_json::to_vec(&fixture.binding).unwrap();
    for name in [
        format!("{}.json", &key.as_str()[..16]),
        format!("{}.JSON", key.as_str()),
        format!("{}.json", key.as_str().to_uppercase()),
    ] {
        fixture.write(&name, &bytes).unwrap();
    }
    assert!(
        StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .is_none()
    );
    let mut wrong = serde_json::to_value(&fixture.binding).unwrap();
    wrong["worktree"] = serde_json::json!("/different");
    fixture
        .write(&fixture.filename(), &serde_json::to_vec(&wrong).unwrap())
        .unwrap();
    assert!(matches!(
        StoredAssociation::open(&fixture.lock, &fixture.worktree),
        Err(AssociationError::InvalidBinding)
    ));
}

#[test]
fn stored_association_refuses_malformed_oversized_and_insecure_existing_entries() {
    for kind in ["malformed", "oversized", "mode", "links", "symlink"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let bytes = match kind {
            "malformed" => b"{\"version\":2}".to_vec(),
            "oversized" => vec![b' '; oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES + 1],
            _ => serde_json::to_vec(&fixture.binding).unwrap(),
        };
        fixture.write(&fixture.filename(), &bytes).unwrap();
        match kind {
            "mode" => {
                fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o644)).unwrap();
            }
            "links" => fs::hard_link(fixture.path(), fixture.scratch.join("alias")).unwrap(),
            "symlink" => {
                fs::rename(fixture.path(), fixture.path().with_extension("original")).unwrap();
                symlink(fixture.path().with_extension("original"), fixture.path()).unwrap();
            }
            _ => {}
        }
        assert!(
            StoredAssociation::open(&fixture.lock, &fixture.worktree).is_err(),
            "{kind}"
        );
        assert_eq!(fs::read(fixture.path()).unwrap(), bytes);
    }
}

#[test]
fn stored_association_checks_lock_and_worktree_before_snapshot_io() {
    for change in [
        "lock-mode",
        "lock-links",
        "lock-name",
        "namespace",
        "worktree-alias",
        "data-alias",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        fixture.seed().unwrap();
        fixture.invalidate(change).unwrap();
        let called = Cell::new(false);
        assert!(
            StoredAssociation::open_with(&fixture.lock, &fixture.worktree, |_, _| {
                called.set(true);
                unreachable!()
            })
            .is_err()
        );
        assert!(!called.get(), "{change}");
    }
}

#[test]
fn stored_association_rechecks_initial_absence_and_success_but_preserves_native_errors() {
    for change in ["lock-mode", "namespace", "worktree-alias", "data-alias"] {
        for result_kind in ["absent", "success", "native-error"] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            if result_kind == "success" {
                fixture.seed().unwrap();
            }
            let result =
                StoredAssociation::open_with(&fixture.lock, &fixture.worktree, |parent, name| {
                    let opened = if result_kind == "native-error" {
                        Err(ProtectedSnapshotError::File(PrivateFileError::Io(
                            io::Error::from_raw_os_error(13),
                        )))
                    } else {
                        ProtectedBindingSnapshot::open(parent, name)
                    };
                    fixture.invalidate(change).unwrap();
                    opened
                });
            if result_kind == "native-error" {
                assert!(
                    matches!(result, Err(AssociationError::Snapshot(ProtectedSnapshotError::File(PrivateFileError::Io(error)))) if error.raw_os_error() == Some(13))
                );
            } else {
                assert!(
                    matches!(
                        result,
                        Err(AssociationError::Lock(_) | AssociationError::Identity(_))
                    ),
                    "{change} {result_kind}"
                );
            }
        }
    }
}

#[test]
fn stored_association_retains_original_bytes_object_lock_and_worktree_at_every_use() {
    for change in [
        "bytes",
        "object",
        "lock-mode",
        "lock-name",
        "namespace",
        "worktree-alias",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        fixture.seed().unwrap();
        let mut selected = StoredAssociation::open(&fixture.lock, &fixture.worktree)
            .unwrap()
            .unwrap();
        fixture.invalidate(change).unwrap();
        assert!(selected.binding().is_err(), "{change}");
        assert!(
            selected.require_match(&fixture.binding).is_err(),
            "{change}"
        );
        let called = Cell::new(false);
        assert!(
            selected
                .sync_with(
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                    |_| unreachable!()
                )
                .is_err()
        );
        assert!(!called.get(), "{change}");
    }
}

mod durability;

mod snapshot;

mod frame;

mod absence;
