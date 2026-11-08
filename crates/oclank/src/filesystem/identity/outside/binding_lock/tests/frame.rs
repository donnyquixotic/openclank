use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::{IdentityError, VerificationError};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn supported_lock(fixture: &Fixture) -> Result<Option<BindingLock>, BindingLockError> {
    let supported = fixture.supported()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(supported);
    }
    supported.then(|| fixture.acquire()).transpose()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn nodes(held: &BindingLock) -> usize {
    let mut nodes = HashSet::new();
    for root in held
        .data
        .dependencies()
        .into_iter()
        .chain(held.worktrees.outside().dependencies())
    {
        let mut next = Some(root);
        while let Some(directory) = next {
            nodes.insert(std::ptr::from_ref(directory));
            next = directory.original_anchor();
        }
    }
    nodes.len()
}

fn census(held: &BindingLock) -> Result<usize, BindingLockError> {
    let queries = Cell::new(0);
    held.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| queries.set(queries.get() + 1),
    ))?;
    Ok(queries.get())
}

#[test]
fn binding_owner_shares_original_graph_at_each_fresh_call_without_reading_lock_bytes() {
    let fixture = Fixture::new().unwrap();
    let Some(held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    fs::write(fixture.lock_path(), b"opaque original bytes").unwrap();
    let n = nodes(&held);
    assert_eq!(n, 5);
    for _ in 0..2 {
        let scope = OpenCountScope::start().unwrap();
        assert_eq!(census(&held).unwrap(), 2 * native_queries() * n + 4 * 2 + 7);
        let count = scope.finish_counts().unwrap();
        assert_eq!(
            count.directories,
            2 * u64::try_from(native_opens() * n).unwrap()
        );
        assert_eq!(count.entries, 1);
    }
    let scope = OpenCountScope::start().unwrap();
    held.recheck().unwrap();
    assert_eq!(
        scope.finish_counts().unwrap().directories,
        u64::try_from(10 * native_opens()).unwrap()
    );
    let scope = OpenCountScope::start().unwrap();
    held.data.recheck().unwrap();
    held.worktrees.recheck().unwrap();
    held.file.recheck().unwrap();
    assert_eq!(
        scope.finish_counts().unwrap().directories,
        u64::try_from(24 * native_opens()).unwrap()
    );
    assert_eq!(held.file.file().stream_position().unwrap(), 0);
    assert_eq!(
        fs::read(fixture.lock_path()).unwrap(),
        b"opaque original bytes"
    );
}

#[test]
fn binding_owner_keeps_distinct_original_data_roots_through_closing() {
    for alias in ["extra-data", "extra-repository", "extra-worktree"] {
        let fixture = Fixture::new().unwrap();
        let Some(mut held) = supported_lock(&fixture).unwrap() else {
            return;
        };
        for name in ["data", "repository", "worktree"] {
            symlink(name, fixture.scratch.join(format!("extra-{name}"))).unwrap();
        }
        let repository =
            DirectoryIdentity::open(&fixture.scratch.join("extra-repository")).unwrap();
        let worktree = DirectoryIdentity::open(&fixture.scratch.join("extra-worktree")).unwrap();
        held.data = OutsideDirectory::open_existing(
            &fixture.scratch.join("extra-data"),
            &repository,
            &worktree,
        )
        .unwrap();
        let n = nodes(&held);
        assert_eq!(n, 8);
        let scope = OpenCountScope::start().unwrap();
        assert_eq!(census(&held).unwrap(), 2 * native_queries() * n + 8 + 7);
        assert_eq!(
            scope.finish_counts().unwrap().directories,
            u64::try_from(16 * native_opens()).unwrap()
        );
        let queries = Cell::new(0);
        let result = held.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == native_queries() * n + 4 + 7 {
                    fs::remove_file(fixture.scratch.join(alias)).unwrap();
                    fs::create_dir(fixture.scratch.join(alias)).unwrap();
                }
            },
        ));
        assert!(result.is_err(), "{alias}");
        assert!(held.recheck().is_err());
    }
}

#[test]
fn binding_owner_requires_original_private_parent_before_any_io() {
    let fixture = Fixture::new().unwrap();
    let Some(mut held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    let other = PrivateDirectory::open(
        &held.data,
        OsStr::new("bindings"),
        InvocationUser::capture(),
    )
    .unwrap();
    held.worktrees = other.open_child(OsStr::new("worktrees")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        held.recheck(),
        Err(BindingLockError::File(PrivateFileError::Changed))
    ));
    assert_eq!(scope.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn binding_owner_controls_every_query_and_preempts_without_io() {
    let fixture = Fixture::new().unwrap();
    let Some(held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    for stop in 1..=census(&held).unwrap() {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let result = held.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            },
        ));
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let scope = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        held.recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        held.recheck_controlled(VerificationControl::bounded(
            Instant::now(),
            &CancellationToken::new(),
        ))
        .is_err()
    );
    assert_eq!(scope.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn binding_owner_closes_private_facets_and_keeps_native_failure_before_late_cancel() {
    for change in ["bindings", "worktrees"] {
        let fixture = Fixture::new().unwrap();
        let Some(held) = supported_lock(&fixture).unwrap() else {
            return;
        };
        let queries = Cell::new(0);
        let result = held.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == native_queries() * nodes(&held) + 4 + 7 {
                    fixture.invalidate(change).unwrap();
                }
            },
        ));
        assert!(result.is_err(), "{change}");
    }
    let fixture = Fixture::new().unwrap();
    let Some(held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    let opening = native_queries() * nodes(&held) + 4;
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let result = held.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &|| {
            queries.set(queries.get() + 1);
            if queries.get() == opening {
                fixture.invalidate("missing").unwrap();
            }
            if queries.get() == opening + 1 {
                cancel.cancel();
            }
        },
    ));
    assert!(matches!(
        result,
        Err(BindingLockError::File(PrivateFileError::Changed))
    ));
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), opening + 1);
}

#[test]
fn binding_owner_keeps_original_first_and_final_query_deadlines() {
    let fixture = Fixture::new().unwrap();
    let Some(held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    for stop in [1, census(&held).unwrap()] {
        let queries = Cell::new(0);
        let end = Instant::now() + Duration::from_secs(1);
        let result = held.recheck_controlled(VerificationControl::with_query_hook(
            end,
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            },
        ));
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
}

const fn verification_failure(error: &BindingLockError) -> Option<VerificationError> {
    match error {
        BindingLockError::File(PrivateFileError::Identity(IdentityError::Verification(error))) => {
            Some(*error)
        }
        BindingLockError::Directory(error)
        | BindingLockError::File(PrivateFileError::Private(error)) => match error {
            PrivateError::Outside(super::super::super::OutsideError::Identity(
                IdentityError::Verification(error),
            ))
            | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(
                error,
            ))) => Some(*error),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn binding_owner_keeps_named_root_requirements_for_equivalent_objects() {
    let fixture = Fixture::new().unwrap();
    let Some(held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    held.require_roots(&fixture.repository, &fixture.worktree)
        .unwrap();
    let equivalent = DirectoryIdentity::open(&fixture.scratch.join("repository")).unwrap();
    held.require_roots(&equivalent, &fixture.worktree).unwrap();
    assert!(matches!(
        held.require_roots(&fixture.worktree, &fixture.worktree),
        Err(BindingLockError::WrongRoots)
    ));
    fixture.invalidate("repository-alias").unwrap();
    assert!(held.require_roots(&equivalent, &fixture.worktree).is_err());
}

#[test]
fn binding_owner_checks_the_data_outside_facet_before_file_io() {
    let fixture = Fixture::new().unwrap();
    let Some(mut held) = supported_lock(&fixture).unwrap() else {
        return;
    };
    held.data.repository = DirectoryIdentity::open(held.data.canonical_path()).unwrap();
    let n = nodes(&held);
    let queries = Cell::new(0);
    let result = held.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| queries.set(queries.get() + 1),
    ));
    assert!(matches!(
        result,
        Err(BindingLockError::Directory(PrivateError::Outside(
            super::super::super::OutsideError::InsideRepository,
        )))
    ));
    assert_eq!(queries.get(), native_queries() * n);
}
