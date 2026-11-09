use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct Fixture {
    pub(super) scratch: Scratch,
    pub(super) main: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> TestResult<Option<Self>> {
        let scratch = Scratch::created("association-scope");
        let main = scratch.join("main");
        fs::create_dir_all(main.join(".git/objects"))?;
        fs::create_dir_all(main.join("deep/inside"))?;
        fs::write(main.join(".git/HEAD"), b"head")?;
        fs::write(main.join(".git/config"), b"never evaluated\xff")?;
        let fixture = Self { scratch, main };
        if rustix::fs::fstatfs(File::open(&fixture.scratch)?)?.f_type != 0xef53 {
            let discovery = fixture.discover(".")?;
            assert!(matches!(
                fixture.lock(&discovery),
                Err(BindingLockError::Directory(PrivateError::Protection(
                    ProtectionError::UnsupportedProtection
                )))
            ));
            return Ok(None);
        }
        Ok(Some(fixture))
    }

    pub(super) fn discover(&self, relative: &str) -> Result<RepositoryDiscovery, DiscoveryError> {
        RepositoryDiscovery::within_fixture(&self.main.join(relative), &self.scratch)
    }

    pub(super) fn lock(
        &self,
        discovery: &RepositoryDiscovery,
    ) -> Result<BindingLock, BindingLockError> {
        BindingLock::acquire(
            &self.scratch.join("data"),
            discovery.repository(),
            discovery.worktree(),
            InvocationUser::capture(),
        )
    }

    pub(super) fn linked(&self) -> TestResult<RepositoryBinding> {
        fs::create_dir_all(self.main.join("branch/deep"))?;
        self.linked_within(&self.main, "branch")
    }

    /// Adds a linked worktree directly inside `parent`; `name` also names its private Git directory.
    pub(super) fn linked_within(&self, parent: &Path, name: &str) -> TestResult<RepositoryBinding> {
        let branch = parent.join(name);
        let private = self.main.join(".git/worktrees").join(name);
        fs::create_dir_all(&branch)?;
        fs::create_dir_all(&private)?;
        fs::write(
            branch.join(".git"),
            format!(
                "gitdir: {}",
                private
                    .to_str()
                    .ok_or_else(|| io::Error::other("unrepresentable fixture"))?
            ),
        )?;
        fs::write(private.join("HEAD"), b"private head")?;
        fs::write(private.join("commondir"), b"../..")?;
        fs::write(
            private.join("gitdir"),
            branch.join(".git").as_os_str().as_encoded_bytes(),
        )?;
        let discovery = RepositoryDiscovery::within_fixture(&branch, &self.scratch)?;
        Ok(represented(
            discovery.repository(),
            discovery.worktree(),
            discovery.git(),
            discovery.common(),
        )?)
    }

    pub(super) fn ordinary(&self) -> TestResult<RepositoryBinding> {
        let discovery = self.discover(".")?;
        Ok(represented(
            discovery.repository(),
            discovery.worktree(),
            discovery.git(),
            discovery.common(),
        )?)
    }
}

pub(super) fn path(lock: &BindingLock, binding: &RepositoryBinding) -> PathBuf {
    lock.worktrees()
        .outside()
        .canonical_path()
        .join(format!("{}.json", binding.worktree_key().as_str()))
}

pub(super) fn store(lock: &BindingLock, binding: &RepositoryBinding) -> TestResult<()> {
    let name = format!("{}.json", binding.worktree_key().as_str());
    let selected = PrivateFile::create_new(lock.worktrees(), std::ffi::OsStr::new(&name))?;
    let mut file = selected.file();
    file.write_all(&serde_json::to_vec(binding)?)?;
    Ok(())
}

fn change(binding: &RepositoryBinding, field: &str, value: &str) -> TestResult<RepositoryBinding> {
    let mut json = serde_json::to_value(binding)?;
    if field.ends_with("dir") {
        json["git"][field] = serde_json::json!(value);
    } else {
        json[field] = serde_json::json!(value);
    }
    Ok(RepositoryBinding::decode(&serde_json::to_vec(&json)?)?)
}

fn selected<'lock>(
    lock: &'lock BindingLock,
    binding: &RepositoryBinding,
) -> TestResult<StoredAssociation<'lock>> {
    let directory = DirectoryIdentity::open(Path::new(binding.worktree()))?;
    Ok(StoredAssociation::open(lock, &directory)?
        .ok_or_else(|| io::Error::other("fixture association missing"))?)
}

#[test]
fn binding_scope_candidate_checks_the_original_lock_roots_and_live_layout() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    fixture.linked().unwrap();
    for relative in [".", "branch/deep"] {
        let mut discovery = fixture.discover(relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let live = candidate(&lock, &mut discovery).unwrap();
        assert_eq!(live.repository(), fixture.main.to_str().unwrap());
        assert_eq!(
            live.git().common_dir(),
            fixture.main.join(".git").to_str().unwrap()
        );
        let expected = if relative == "." {
            fixture.main.clone()
        } else {
            fixture.main.join("branch")
        };
        assert_eq!(live.worktree(), expected.to_str().unwrap());
        let head = if relative == "." {
            fixture.main.join(".git/HEAD")
        } else {
            fixture.main.join(".git/worktrees/branch/HEAD")
        };
        fs::remove_file(head).unwrap();
        assert!(candidate(&lock, &mut discovery).is_err());
        if relative == "." {
            fs::write(fixture.main.join(".git/HEAD"), b"head").unwrap();
        }
    }
}

#[test]
fn binding_scope_checks_shared_ancestors_and_every_exact_tuple_member() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let branch = fixture.linked().unwrap();
    let ordinary = fixture.ordinary().unwrap();
    let mut discovery = fixture.discover("branch/deep").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let live = candidate(&lock, &mut discovery).unwrap();
    for binding in [&ordinary, &branch] {
        store(&lock, binding).unwrap();
        let mut association = selected(&lock, binding).unwrap();
        require_scope(&live, &mut association).unwrap();
        for field in ["repository", "common_dir"] {
            assert!(matches!(
                require_scope(
                    &change(&live, field, "/different").unwrap(),
                    &mut association
                ),
                Err(ScopeError::ScopeConflict)
            ));
        }
    }
    let mut association = selected(&lock, &branch).unwrap();
    assert!(matches!(
        require_scope(
            &change(&live, "git_dir", "/different").unwrap(),
            &mut association
        ),
        Err(ScopeError::Association(AssociationError::InvalidBinding))
    ));
}

#[test]
fn binding_scope_refuses_missing_inner_layout_without_enclosing_fallback() {
    for relative in ["branch", "branch/deep"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let branch = fixture.linked().unwrap();
        let lock = fixture.lock(&fixture.discover("branch").unwrap()).unwrap();
        store(&lock, &branch).unwrap();
        store(&lock, &fixture.ordinary().unwrap()).unwrap();
        drop(lock);
        let marker = fixture.main.join("branch/.git");
        let bytes = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        let mut discovery = fixture.discover(relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let live = candidate(&lock, &mut discovery).unwrap();
        let mut association = selected(&lock, &branch).unwrap();
        assert!(matches!(
            require_scope(&live, &mut association),
            Err(ScopeError::MissingEstablishedLayout)
        ));
        drop(association);
        drop(lock);
        fs::write(marker, bytes).unwrap();
        let mut discovery = fixture.discover(relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        require_scope(
            &candidate(&lock, &mut discovery).unwrap(),
            &mut selected(&lock, &branch).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn binding_scope_checks_restored_or_forged_inner_layout_at_its_own_root() {
    for restore in [true, false] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let branch = fixture.linked().unwrap();
        let lock = fixture.lock(&fixture.discover("branch").unwrap()).unwrap();
        store(&lock, &branch).unwrap();
        drop(lock);
        let marker = fixture.main.join("branch/.git");
        let bytes = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        let mut discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let live = candidate(&lock, &mut discovery).unwrap();
        let mut association = selected(&lock, &branch).unwrap();
        if restore {
            fs::write(marker, bytes).unwrap();
        } else {
            fs::create_dir_all(marker.join("objects")).unwrap();
            fs::write(marker.join("HEAD"), b"head").unwrap();
            fs::write(marker.join("config"), b"not evaluated").unwrap();
        }
        let result = require_scope(&live, &mut association);
        if restore {
            assert!(matches!(result, Err(ScopeError::SkippedWorktree)));
        } else {
            assert!(matches!(
                result,
                Err(ScopeError::Association(AssociationError::InvalidBinding))
            ));
        }
    }
}

#[test]
fn binding_scope_candidate_refuses_mismatched_original_repository_and_worktree_roots() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    fixture.linked().unwrap();
    for different in ["repository", "worktree"] {
        let mut discovery = fixture.discover("branch").unwrap();
        let lock = if different == "repository" {
            let other = fixture.scratch.join("other");
            fs::create_dir(&other).unwrap();
            let other = DirectoryIdentity::open(&other).unwrap();
            BindingLock::acquire(
                &fixture.main.join("authority-data"),
                &other,
                discovery.worktree(),
                InvocationUser::capture(),
            )
            .unwrap()
        } else {
            fixture.lock(&fixture.discover(".").unwrap()).unwrap()
        };
        assert!(matches!(
            candidate(&lock, &mut discovery),
            Err(ScopeError::Lock(BindingLockError::WrongRoots))
        ));
    }
}

mod durability;
mod retained;

mod assertion;
