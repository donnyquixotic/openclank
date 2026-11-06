use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use std::cell::Cell;
use std::io;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn origins(
    separate_worktree: bool,
) -> Result<(Scratch, ContextOrigins), Box<dyn std::error::Error>> {
    let scratch = Scratch::created("context-origin-graph");
    fs::create_dir(scratch.join("repository"))?;
    fs::create_dir(scratch.join("data"))?;
    symlink("repository", scratch.join("alias"))?;
    let repository = DirectoryIdentity::open(&scratch.join("repository"))?;
    let worktree = if separate_worktree {
        DirectoryIdentity::open(&scratch.join("alias"))?
    } else {
        Arc::clone(&repository)
    };
    let parent = NativeDirectory::open(&scratch)?;
    let data = parent.open_child(std::ffi::OsStr::new("data"))?;
    Ok((
        scratch,
        ContextOrigins {
            repository,
            worktree,
            data,
        },
    ))
}

#[test]
fn context_origins_share_only_exact_retained_identity_work_in_each_fresh_frame() {
    for separate in [false, true] {
        let (_scratch, origins) = origins(separate).unwrap();
        assert_eq!(
            Arc::ptr_eq(origins.repository(), origins.worktree()),
            !separate
        );
        let count = OpenCountScope::start().unwrap();
        origins.repository.recheck().unwrap();
        origins.worktree.recheck().unwrap();
        origins.data.recheck().unwrap();
        assert_eq!(count.finish().unwrap(), 16);
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            origins.recheck().unwrap();
            assert_eq!(count.finish().unwrap(), if separate { 16 } else { 12 });
        }
    }
}

#[test]
fn context_origins_controls_cover_every_original_graph_query_and_release_no_prefix() {
    for separate in [false, true] {
        let (_scratch, origins) = origins(separate).unwrap();
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || queries.set(queries.get() + 1);
        origins
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &hook,
            ))
            .unwrap();
        let total = queries.get();
        assert_eq!(total, if separate { 64 } else { 48 });
        for stop in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                origins.recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &cancel,
                    &hook
                )),
                Err(IdentityError::Verification(VerificationError::Cancelled))
            ));
            assert_eq!(queries.get(), stop);
        }
    }
}

#[test]
fn context_origins_closing_keeps_each_original_role_and_transitive_data_selection() {
    for name in ["repository", "alias", "data"] {
        let (scratch, origins) = origins(true).unwrap();
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == 32 {
                fs::rename(scratch.join(name), scratch.join("retired")).unwrap();
                fs::create_dir(scratch.join(name)).unwrap();
            }
        };
        assert!(
            origins
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &cancel,
                    &hook
                ))
                .is_err(),
            "{name}"
        );
        assert!(queries.get() > 32);
        assert!(origins.recheck().is_err(), "{name}");
    }
    let (scratch, origins) = origins(false).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 24 {
            let moved = scratch.with_extension("moved");
            fs::rename(scratch.as_ref(), &moved).unwrap();
            fs::create_dir(scratch.as_ref()).unwrap();
            fs::rename(moved, scratch.join("retired")).unwrap();
        }
    };
    assert!(
        origins
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &hook
            ))
            .is_err()
    );
    assert!(queries.get() > 24);
}

#[test]
fn context_origins_original_deadline_rejects_opening_and_final_closing_queries() {
    let (_scratch, origins) = origins(false).unwrap();
    for stop in [1, 48] {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            origins.recheck_controlled(VerificationControl::with_query_hook(
                deadline, &cancel, &hook
            )),
            Err(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn context_origins_original_native_failure_stays_first_and_preempted_checks_do_no_io() {
    let (scratch, origins) = origins(false).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        origins.recheck_controlled(VerificationControl::bounded(deadline(), &cancel)),
        Err(IdentityError::Verification(VerificationError::Cancelled))
    ));
    assert_eq!(count.finish().unwrap(), 0);
    let cancel = CancellationToken::new();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        origins.recheck_controlled(VerificationControl::bounded(Instant::now(), &cancel)),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    assert_eq!(count.finish().unwrap(), 0);
    fs::remove_dir(scratch.join("repository")).unwrap();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        cancel.cancel();
    };
    let count = OpenCountScope::start().unwrap();
    assert!(
        matches!(origins.recheck_controlled(VerificationControl::with_query_hook(deadline(), &cancel, &hook)), Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 1);
    assert_eq!(count.finish().unwrap(), 1);
}
