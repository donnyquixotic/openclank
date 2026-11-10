use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::filesystem::identity::context::RootContext;
use crate::filesystem::identity::context::tests::{Fixture, deadline, observed};

pub(super) fn root(
    fixture: &Fixture,
) -> Result<Option<ContextObservation>, Box<dyn std::error::Error>> {
    let Some(origins) = fixture.origins(Path::new("data"))? else {
        return Ok(None);
    };
    let Some(context) = observed(origins)? else {
        return Ok(None);
    };
    match context {
        RootContext::NotExcluded(context) => Ok(Some(context)),
        RootContext::Excluded => Err(io::Error::other("fixture root excluded").into()),
    }
}

fn included(context: DirectoryContext<'_>) -> io::Result<ContextDirectory<'_>> {
    match context {
        DirectoryContext::NotExcluded(context) => Ok(context),
        DirectoryContext::Excluded => Err(io::Error::other("fixture directory excluded")),
    }
}

#[test]
fn descendant_floors_stay_live_for_new_entries_and_future_native_names() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cursor = root.directory(deadline(), &cancel).unwrap();
    let cases: &[(&[&str], bool)] = &[
        (&["future", ".OCLANK", "file"], true),
        (&[".oclank-old", "file"], false),
        (&[".oclan\u{212a}", "file"], false),
        (&[".config", "gh", "hosts"], true),
        (&[".config", "other", "gh", "hosts"], false),
        (&["future", "cert.pem"], true),
    ];
    for (names, expected) in cases {
        assert_eq!(
            cursor
                .excludes_missing_names(names.iter().map(OsStr::new), deadline(), &cancel)
                .unwrap(),
            *expected
        );
    }
    for (name, expected) in [(b".ENV.\xff".as_slice(), true), (b".oclank\xff", false)] {
        assert_eq!(
            cursor
                .excludes_missing_names([OsStr::from_bytes(name)], deadline(), &cancel)
                .unwrap(),
            expected
        );
    }
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::create_dir(worktree.join(".oclank")).unwrap();
    assert!(matches!(
        cursor
            .select_directory(OsStr::new(".oclank"), deadline(), &cancel)
            .unwrap(),
        DirectoryContext::Excluded
    ));
}

#[test]
fn descendant_r_exception_requires_the_actual_object_and_cannot_erase_an_excluded_ancestor() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("branch/.oclank", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cursor = root.directory(deadline(), &cancel).unwrap();
    assert!(
        cursor
            .excludes_missing_names(
                [OsStr::new("future"), OsStr::new(".oclank")],
                deadline(),
                &cancel,
            )
            .unwrap()
    );
    let entered = included(
        cursor
            .select_directory(OsStr::new(".oclank"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    fs::create_dir(fixture.scratch.join("branch/.oclank/nested")).unwrap();
    let nested = included(
        entered
            .select_directory(OsStr::new("nested"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    assert!(
        !nested
            .excludes_missing_names([OsStr::new(".oclank")], deadline(), &cancel)
            .unwrap()
    );
    assert!(
        !entered
            .excludes_missing_names([OsStr::new(".oclank")], deadline(), &cancel)
            .unwrap()
    );
    assert!(
        entered
            .excludes_missing_names([OsStr::new(".ssh")], deadline(), &cancel)
            .unwrap()
    );
    for repository in ["main/.oclank", "branch/.oclank/repo"] {
        let fixture = Fixture::new(repository, "branch").unwrap();
        let Some(root) = self::root(&fixture).unwrap() else {
            return;
        };
        let worktree = Path::new(fixture.discovery.worktree().recorded_path());
        fs::create_dir_all(worktree.join(".oclank")).unwrap();
        let cursor = root.directory(deadline(), &cancel).unwrap();
        assert!(matches!(
            cursor
                .select_directory(OsStr::new(".oclank"), deadline(), &cancel)
                .unwrap(),
            DirectoryContext::Excluded
        ));
    }
}

#[test]
fn descendant_pairs_use_immediate_native_parents_without_lossy_conversion() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::create_dir_all(worktree.join(".config/other/gh")).unwrap();
    fs::create_dir(worktree.join(".config/gh")).unwrap();
    let opaque = OsStr::from_bytes(b".oclank\xff");
    fs::create_dir(worktree.join(opaque)).unwrap();
    let cursor = root.directory(deadline(), &cancel).unwrap();
    let config = included(
        cursor
            .select_directory(OsStr::new(".config"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        config
            .select_directory(OsStr::new("gh"), deadline(), &cancel)
            .unwrap(),
        DirectoryContext::Excluded
    ));
    let other = included(
        config
            .select_directory(OsStr::new("other"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    included(
        other
            .select_directory(OsStr::new("gh"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap()
    .recheck(deadline(), &cancel)
    .unwrap();
    let selected = included(
        cursor
            .select_directory(opaque, deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(selected.native().canonical_path(), worktree.join(opaque));
}

#[test]
fn descendant_context_rejects_escapes_invalid_names_links_and_wrong_kinds() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::create_dir(worktree.join("real")).unwrap();
    fs::write(worktree.join("file"), b"not read").unwrap();
    symlink("real", worktree.join("alias")).unwrap();
    let cursor = root.directory(deadline(), &cancel).unwrap();
    for name in ["", ".", "..", "/", "a/b", "name\0"] {
        assert!(matches!(
            cursor.select_directory(OsStr::new(name), deadline(), &cancel),
            Err(ContextError::Identity(IdentityError::InvalidName))
        ));
        assert!(
            cursor
                .excludes_missing_names([OsStr::new(name)], deadline(), &cancel)
                .is_err()
        );
    }
    for name in ["file", "alias", "absent"] {
        assert!(
            cursor
                .select_directory(OsStr::new(name), deadline(), &cancel)
                .is_err()
        );
    }
}

#[test]
fn descendant_context_keeps_every_original_parent_and_never_adopts_an_outside_directory() {
    let cancel = CancellationToken::new();
    for target in ["a/b", "a"] {
        let fixture = Fixture::new("main", "branch").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let worktree = Path::new(fixture.discovery.worktree().recorded_path());
        fs::create_dir_all(worktree.join("a/b")).unwrap();
        let cursor = root.directory(deadline(), &cancel).unwrap();
        let a = included(
            cursor
                .select_directory(OsStr::new("a"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        let b = included(
            a.select_directory(OsStr::new("b"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        fs::rename(worktree.join(target), worktree.join("original")).unwrap();
        fs::create_dir_all(worktree.join("a/b")).unwrap();
        assert!(b.recheck(deadline(), &cancel).is_err());
    }
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    fs::create_dir(fixture.scratch.join("branch-copy")).unwrap();
    let mut cursor = root.directory(deadline(), &cancel).unwrap();
    cursor.native = NativeDirectory::open(&fixture.scratch.join("branch-copy")).unwrap();
    assert!(cursor.recheck(deadline(), &cancel).is_err());
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_some() {
        cursor.native = NativeDirectory::open(Path::new("/boot")).unwrap();
        assert!(cursor.recheck(deadline(), &cancel).is_err());
    }
}

#[test]
fn descendant_mount_guard_requires_every_original_native_mount_field() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root
        .directory(deadline(), &CancellationToken::new())
        .unwrap();
    let wanted = directory_mount(directory.native()).unwrap();
    require_mount(directory.native(), wanted).unwrap();
    for wrong in [
        MountIdentity {
            id: wanted.id ^ 1,
            ..wanted
        },
        MountIdentity {
            major: wanted.major ^ 1,
            ..wanted
        },
        MountIdentity {
            minor: wanted.minor ^ 1,
            ..wanted
        },
    ] {
        assert!(matches!(
            require_mount(directory.native(), wrong),
            Err(ContextError::Changed)
        ));
    }
}

#[test]
fn descendant_metadata_checks_honor_cancellation_and_the_existing_deadline() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cursor = root
        .directory(deadline(), &CancellationToken::new())
        .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        root.directory(deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        cursor.select_directory(OsStr::new("missing"), deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        cursor.excludes_missing_names([OsStr::new(".ssh")], deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert!(matches!(
        cursor.recheck(Instant::now(), &CancellationToken::new()),
        Err(ContextError::TimedOut)
    ));
    let cancel = CancellationToken::new();
    let seen = std::cell::Cell::new(0);
    let names = std::iter::repeat_n(OsStr::new("ordinary"), 10).inspect(|_| {
        seen.set(seen.get() + 1);
        cancel.cancel();
    });
    assert!(matches!(
        cursor.excludes_missing_names(names, deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert_eq!(seen.get(), 1);
}

mod controls;
