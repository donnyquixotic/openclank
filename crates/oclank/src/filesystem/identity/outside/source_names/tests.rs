use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn acquire(
    data: &Path,
    repository: &Arc<DirectoryIdentity>,
    worktree: &Arc<DirectoryIdentity>,
) -> TestResult<Option<BindingLock>> {
    let selected = BindingLock::acquire(data, repository, worktree, InvocationUser::capture());
    let kind = rustix::fs::fstatfs(File::open(data)?)?.f_type;
    match selected {
        Err(BindingLockError::Directory(PrivateError::Protection(
            ProtectionError::UnsupportedProtection,
        ))) if kind != 0xef53 => Ok(None),
        result => result.map(Some).map_err(Into::into),
    }
}

fn root(scratch: &Scratch, name: &Path) -> TestResult<Arc<DirectoryIdentity>> {
    let path = scratch.join(name);
    fs::create_dir_all(&path)?;
    DirectoryIdentity::open(&path).map_err(Into::into)
}

#[test]
fn binding_source_names_use_full_exact_root_keys_without_reading_sources() {
    let fixture = Scratch::created("binding-source-names");
    let repository = root(&fixture, Path::new("main")).unwrap();
    let Some(lock) = acquire(&fixture.join("data"), &repository, &repository).unwrap() else {
        return;
    };
    fs::create_dir_all(fixture.join("data/rules")).unwrap();
    fs::write(
        fixture.join("data/rules/global.toml"),
        b"invalid untrusted\xff",
    )
    .unwrap();
    fs::create_dir_all(fixture.join("main/deep/.oclank")).unwrap();
    fs::write(fixture.join("main/deep/.oclank/config.toml"), b"ignored").unwrap();
    let names = SourceNames::select(&lock).unwrap();
    let rules = fixture.join("data/rules");
    let key = ContentHash::of(repository.recorded_path().as_bytes());
    assert_eq!(key.as_str().len(), 64);
    assert_eq!(names.rules(), rules);
    assert_eq!(names.global(), rules.join("global.toml"));
    assert_eq!(
        names.repository(),
        rules.join(format!("{}.toml", key.as_str()))
    );
    assert_eq!(
        names.baseline(),
        rules.join(format!("{}.project.toml", key.as_str()))
    );
    assert_eq!(names.lock(), rules.join(format!("{}.lock", key.as_str())));
    assert_eq!(names.project(), fixture.join("main/.oclank/config.toml"));
    assert_eq!(fs::read(names.global()).unwrap(), b"invalid untrusted\xff");
    assert!(!names.repository().exists());
    assert!(!names.baseline().exists());
    assert!(!names.lock().exists());
}

#[test]
fn binding_source_names_share_main_rules_and_select_each_worktrees_project() {
    let fixture = Scratch::created("binding-source-worktrees");
    let repository = root(&fixture, Path::new("main")).unwrap();
    let first = root(&fixture, Path::new("branch-one")).unwrap();
    let second = root(&fixture, Path::new("branch-two")).unwrap();
    let data = fixture.join("data");
    let Some(lock) = acquire(&data, &repository, &first).unwrap() else {
        return;
    };
    let one = SourceNames::select(&lock).unwrap();
    drop(lock);
    let lock = acquire(&data, &repository, &second).unwrap().unwrap();
    let two = SourceNames::select(&lock).unwrap();
    assert_eq!(one.rules(), two.rules());
    assert_eq!(one.global(), two.global());
    assert_eq!(one.repository(), two.repository());
    assert_eq!(one.baseline(), two.baseline());
    assert_eq!(one.lock(), two.lock());
    assert_eq!(
        one.project(),
        fixture.join("branch-one/.oclank/config.toml")
    );
    assert_eq!(
        two.project(),
        fixture.join("branch-two/.oclank/config.toml")
    );
    assert!(one != two);
    drop(lock);
    let lock = acquire(&data, &first, &first).unwrap().unwrap();
    let other = SourceNames::select(&lock).unwrap();
    assert_eq!(one.global(), other.global());
    assert_ne!(one.repository(), other.repository());
    assert_ne!(one.baseline(), other.baseline());
    assert_ne!(one.lock(), other.lock());
}

#[test]
fn binding_source_names_preserve_native_data_names_and_recheck_original_aliases() {
    let fixture = Scratch::created("binding-source-native");
    let repository = root(&fixture, Path::new("main")).unwrap();
    let native = std::ffi::OsString::from_vec(b"data-\xff".to_vec());
    let data = fixture.join(native);
    fs::create_dir(&data).unwrap();
    symlink(&data, fixture.join("data-alias")).unwrap();
    let Some(lock) = acquire(&fixture.join("data-alias"), &repository, &repository).unwrap() else {
        return;
    };
    let original = SourceNames::select(&lock).unwrap();
    assert_eq!(original.rules(), data.join("rules"));
    assert!(original.rules().to_str().is_none());
    assert!(!data.join("rules").exists());
    drop(lock);
    let lock = acquire(&data, &repository, &repository).unwrap().unwrap();
    assert!(original == SourceNames::select(&lock).unwrap());
    drop(lock);
    let lock = acquire(&fixture.join("data-alias"), &repository, &repository)
        .unwrap()
        .unwrap();
    fs::remove_file(fixture.join("data-alias")).unwrap();
    fs::create_dir(fixture.join("data-alias")).unwrap();
    assert!(SourceNames::select(&lock).is_err());
}

#[test]
fn binding_source_names_refuse_trusted_locations_inside_either_root_and_changed_lock() {
    for target in [
        "rules",
        "rules/global.toml",
        "repository",
        "baseline",
        "lock",
    ] {
        let fixture = Scratch::created("binding-source-containment");
        let repository = root(&fixture, Path::new("main")).unwrap();
        let key = ContentHash::of(repository.recorded_path().as_bytes());
        let target = match target {
            "repository" => format!("rules/{}.toml", key.as_str()),
            "baseline" => format!("rules/{}.project.toml", key.as_str()),
            "lock" => format!("rules/{}.lock", key.as_str()),
            other => other.to_owned(),
        };
        let worktree = root(&fixture, &Path::new("data").join(target)).unwrap();
        let Some(lock) = acquire(&fixture.join("data"), &repository, &worktree).unwrap() else {
            return;
        };
        assert!(matches!(
            SourceNames::select(&lock),
            Err(BindingLockError::Directory(PrivateError::Outside(
                OutsideError::InsideRepository
            )))
        ));
    }
    let fixture = Scratch::created("binding-source-repository-containment");
    let repository = root(&fixture, Path::new("data/rules/global.toml")).unwrap();
    let worktree = root(&fixture, Path::new("branch")).unwrap();
    let Some(lock) = acquire(&fixture.join("data"), &repository, &worktree).unwrap() else {
        return;
    };
    assert!(SourceNames::select(&lock).is_err());
    drop(lock);
    let repository = root(&fixture, Path::new("main")).unwrap();
    let lock = acquire(&fixture.join("data"), &repository, &worktree)
        .unwrap()
        .unwrap();
    fs::set_permissions(
        fixture.join("data/bindings/lock"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(SourceNames::select(&lock).is_err());
}
