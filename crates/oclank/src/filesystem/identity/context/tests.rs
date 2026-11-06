use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::symlink;
use std::time::Duration;

use super::*;
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::filesystem::identity::mount_table::MountTableError;
use crate::filesystem::identity::name_profile::NameProfileError;
use crate::filesystem::identity::outside::binding_lock::{BindingLock, BindingLockError};
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::procfs::ProcfsError;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

pub(super) struct Fixture {
    pub(super) scratch: Scratch,
    pub(super) discovery: RepositoryDiscovery,
}

impl Fixture {
    pub(super) fn new(
        repository: &str,
        worktree: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let scratch = Scratch::created("root-context");
        let repository = scratch.join(repository);
        let worktree = scratch.join(worktree);
        fs::create_dir_all(repository.join(".git/objects"))?;
        fs::create_dir_all(&worktree)?;
        fs::write(repository.join(".git/HEAD"), b"head")?;
        fs::write(repository.join(".git/config"), b"not evaluated")?;
        if repository != worktree {
            let private = repository.join(".git/worktrees/branch");
            fs::create_dir_all(&private)?;
            let mut locator = b"gitdir: ".to_vec();
            locator.extend_from_slice(private.as_os_str().as_encoded_bytes());
            fs::write(worktree.join(".git"), locator)?;
            fs::write(private.join("HEAD"), b"branch head")?;
            fs::write(private.join("commondir"), b"../..")?;
            fs::write(
                private.join("gitdir"),
                worktree.join(".git").as_os_str().as_encoded_bytes(),
            )?;
        }
        let discovery = RepositoryDiscovery::within_fixture(&worktree, &scratch)?;
        Ok(Self { scratch, discovery })
    }

    pub(super) fn origins(&self, data: &Path) -> Result<Option<ContextOrigins>, BindingLockError> {
        let lock = match BindingLock::acquire(
            &self.scratch.join(data),
            self.discovery.repository(),
            self.discovery.worktree(),
            InvocationUser::capture(),
        ) {
            Err(BindingLockError::Directory(PrivateError::Protection(
                ProtectionError::UnsupportedProtection,
            ))) if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() => {
                return Ok(None);
            }
            result => result?,
        };
        Ok(Some(ContextOrigins::retain(&self.discovery, &lock)?))
    }
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

pub(super) fn observed(origins: ContextOrigins) -> Result<Option<RootContext>, ContextError> {
    match RootContext::observe(origins, deadline(), &CancellationToken::new()) {
        Err(
            ContextError::Name(NameProfileError::Unsupported)
            | ContextError::Kernel(ProcfsError::Table(
                MountTableError::Ambiguous | MountTableError::Subtree,
            )),
        ) if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() => Ok(None),
        result => result.map(Some),
    }
}

#[test]
fn root_context_uses_actual_r_membership_and_native_ancestor_names() {
    for (repository, worktree, inside) in [
        ("repo", "repo", Some(true)),
        ("repo", "repo/nested/w", Some(true)),
        ("repo", "branch", Some(false)),
        ("repo", "branch/.OCLANK/w", None),
        (".oclank", ".oclank", Some(true)),
        ("repo", "repo/.oclank/w", Some(true)),
        (".oclank/repo", ".oclank/repo", None),
        ("branch/repo", "branch", Some(false)),
        (".oclank/branch/repo", ".oclank/branch", None),
        ("repo", "repo/.env.production/w", None),
        ("repo", "branch/.config/gh/w", None),
        ("repo", "branch/.config/other/gh/w", Some(false)),
        ("repo", "branch/.oclank-old/w", Some(false)),
        ("repo", "branch/.oclan\u{212a}/w", Some(false)),
        ("repo", ".SSH", None),
    ] {
        let fixture = Fixture::new(repository, worktree).unwrap();
        let Some(origins) = fixture.origins(Path::new("data")).unwrap() else {
            return;
        };
        let Some(context) = observed(origins).unwrap() else {
            return;
        };
        match (context, inside) {
            (RootContext::Excluded, None) => {}
            (RootContext::NotExcluded(observation), Some(expected)) => {
                assert_eq!(
                    observation.worktree_inside_repository(),
                    expected,
                    "{worktree}"
                );
                observation
                    .recheck(deadline(), &CancellationToken::new())
                    .unwrap();
            }
            _ => panic!("wrong root context for {repository:?}/{worktree:?}"),
        }
    }
}

#[test]
fn root_context_excludes_actual_ancestor_data_before_requiring_a_negative_mount_proof() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(origins) = fixture.origins(Path::new("")).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        RootContext::observe(origins, deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    let Some(origins) = fixture.origins(Path::new("")).unwrap() else {
        return;
    };
    assert!(matches!(
        RootContext::observe(origins, deadline(), &CancellationToken::new()).unwrap(),
        RootContext::Excluded
    ));
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CONTEXT_PROFILE_REFUSAL").is_some() {
        let origins = fixture
            .origins(Path::new("disjoint-data"))
            .unwrap()
            .unwrap();
        assert!(matches!(
            RootContext::observe(origins, deadline(), &CancellationToken::new()),
            Err(ContextError::Kernel(ProcfsError::Table(
                MountTableError::Ambiguous | MountTableError::Subtree
            )))
        ));
    }
}

#[test]
fn root_context_data_relations_preserve_native_objects_and_original_aliases() {
    let fixture = Scratch::created("data-relation");
    fs::create_dir(fixture.join("data")).unwrap();
    fs::create_dir(fixture.join("data-copy")).unwrap();
    symlink("data", fixture.join("alias")).unwrap();
    let worktree = NativeDirectory::open(&fixture.join("data")).unwrap();
    let data = NativeDirectory::open(&fixture.join("alias")).unwrap();
    assert!(matches!(
        data_ancestor(
            &worktree,
            &data,
            VerificationControl::bounded(deadline(), &CancellationToken::new())
        )
        .unwrap(),
        ControlFlow::Break(())
    ));
    fs::remove_file(fixture.join("alias")).unwrap();
    symlink("data-copy", fixture.join("alias")).unwrap();
    assert!(
        data_ancestor(
            &worktree,
            &data,
            VerificationControl::bounded(deadline(), &CancellationToken::new())
        )
        .is_err()
    );
    let other = NativeDirectory::open(&fixture.join("data-copy")).unwrap();
    assert!(matches!(
        data_ancestor(
            &worktree,
            &other,
            VerificationControl::bounded(deadline(), &CancellationToken::new())
        )
        .unwrap(),
        ControlFlow::Continue(_)
    ));
}

#[test]
fn root_context_non_unicode_data_and_prefix_traps_do_not_replace_r_or_d() {
    let fixture = Fixture::new("data-repo", "data-repo").unwrap();
    for data in [OsStr::new("data"), OsStr::from_bytes(b"native-\xff")] {
        let Some(origins) = fixture.origins(Path::new(data)).unwrap() else {
            return;
        };
        let Some(context) = observed(origins).unwrap() else {
            return;
        };
        let RootContext::NotExcluded(observation) = context else {
            panic!("supported disjoint native data must not exclude the root");
        };
        assert!(observation.worktree_inside_repository());
        assert_eq!(
            observation.origins().data().canonical_path(),
            fixture.scratch.join(data)
        );
        observation
            .recheck(deadline(), &CancellationToken::new())
            .unwrap();
    }
}

#[test]
fn root_context_keeps_original_origins_after_lock_release_and_refuses_replacements() {
    for target in ["main", "branch", "private-marker"] {
        let fixture = Fixture::new("main", "branch").unwrap();
        let Some(origins) = fixture.origins(Path::new("private-marker")).unwrap() else {
            return;
        };
        let Some(context) = observed(origins).unwrap() else {
            return;
        };
        let RootContext::NotExcluded(observation) = context else {
            panic!("disjoint data must not exclude the original roots");
        };
        let lock = BindingLock::acquire(
            &fixture.scratch.join("private-marker"),
            observation.origins().repository(),
            observation.origins().worktree(),
            InvocationUser::capture(),
        )
        .unwrap();
        drop(lock);
        fs::rename(
            fixture.scratch.join(target),
            fixture.scratch.join("original"),
        )
        .unwrap();
        fs::create_dir(fixture.scratch.join(target)).unwrap();
        let error = observation
            .recheck(deadline(), &CancellationToken::new())
            .unwrap_err();
        assert!(!format!("{error}").contains("private-marker"));
        assert!(!format!("{error:?}").contains("private-marker"));
    }
}

#[test]
fn root_context_requires_the_original_namespace_root_and_honors_cancellation() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(origins) = fixture.origins(Path::new("data")).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        RootContext::observe(origins, deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    let origins = fixture.origins(Path::new("data")).unwrap().unwrap();
    assert!(matches!(
        RootContext::observe(origins, Instant::now(), &CancellationToken::new()),
        Err(ContextError::TimedOut)
    ));
    let origins = fixture.origins(Path::new("data")).unwrap().unwrap();
    let Some(context) = observed(origins).unwrap() else {
        return;
    };
    let RootContext::NotExcluded(mut observation) = context else {
        panic!("disjoint data must not exclude the original roots");
    };
    assert!(matches!(
        observation.recheck(deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        classify(
            &observation.origins,
            &observation.ancestors,
            VerificationControl::bounded(deadline(), &cancel)
        ),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        classify(
            &observation.origins,
            &observation.ancestors,
            VerificationControl::bounded(Instant::now(), &CancellationToken::new())
        ),
        Err(ContextError::TimedOut)
    ));
    assert!(matches!(
        observation.recheck(Instant::now(), &CancellationToken::new()),
        Err(ContextError::TimedOut)
    ));
    observation.namespace_root = NativeDirectory::open(&fixture.scratch).unwrap();
    assert!(matches!(
        observation.recheck(deadline(), &CancellationToken::new()),
        Err(ContextError::Changed)
    ));
}

mod controls;
