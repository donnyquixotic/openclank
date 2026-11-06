use std::fs;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::filesystem::identity::context::descendants::DirectoryContext;
use crate::filesystem::identity::context::tests::{Fixture, deadline, observed};
use crate::filesystem::identity::context::{ContextObservation, RootContext};

fn root(fixture: &Fixture) -> Result<Option<ContextObservation>, Box<dyn std::error::Error>> {
    let Some(origins) = fixture.origins(Path::new("data"))? else {
        return Ok(None);
    };
    match observed(origins)? {
        None => Ok(None),
        Some(RootContext::NotExcluded(root)) => Ok(Some(root)),
        Some(RootContext::Excluded) => Err(io::Error::other("fixture root excluded").into()),
    }
}

#[test]
fn exact_missing_selection_retains_the_original_native_suffix_without_borrowing_input() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let selected = {
        let names = [
            OsString::from("future"),
            OsStr::from_bytes(b"nested-\xff").to_owned(),
            OsString::from("file"),
        ];
        let borrowed: Vec<_> = names.iter().map(OsString::as_os_str).collect();
        directory
            .select_missing(&borrowed, deadline(), &cancel)
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        selected
            .names()
            .map(OsStr::as_encoded_bytes)
            .collect::<Vec<_>>(),
        [b"future".as_slice(), b"nested-\xff", b"file"]
    );
    selected.recheck(deadline(), &cancel).unwrap();
    assert!(!directory.native().canonical_path().join("future").exists());
}

#[test]
fn exact_missing_selection_refuses_every_existing_entry_including_a_dangling_link() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let path = directory.native().canonical_path();
    fs::write(path.join("file"), b"not read").unwrap();
    fs::create_dir(path.join("directory")).unwrap();
    symlink("absent-target", path.join("dangling")).unwrap();
    rustix::fs::mkfifoat(
        &directory.native().directory().0,
        "fifo",
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    for name in ["file", "directory", "dangling", "fifo"] {
        assert!(matches!(
            directory.select_missing(
                &[OsStr::new(name), OsStr::new("child")],
                deadline(),
                &cancel
            ),
            Err(MissingError::Changed)
        ));
    }
}

#[test]
fn exact_missing_selection_keeps_future_name_floors_and_actual_r_membership() {
    let cancel = CancellationToken::new();
    for (repository, worktree, inside) in [
        ("repo", "repo", true),
        ("repo", "branch", false),
        ("branch/.oclank", "branch", false),
    ] {
        let fixture = Fixture::new(repository, worktree).unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let directory = root.directory(deadline(), &cancel).unwrap();
        for (names, excluded) in [
            (vec!["future", ".OCLANK", "file"], !inside),
            (vec!["future", ".oclank-old", "file"], false),
            (vec!["future", ".env.local", "file"], true),
            (vec!["future", ".config", "gh", "hosts"], true),
            (vec!["future", ".config", "other", "gh"], false),
        ] {
            let names: Vec<_> = names.iter().map(OsStr::new).collect();
            assert_eq!(
                directory
                    .select_missing(&names, deadline(), &cancel)
                    .unwrap()
                    .is_none(),
                excluded
            );
        }
    }
}

#[test]
fn exact_missing_selection_detects_appearance_and_never_adopts_replaced_original_context() {
    let cancel = CancellationToken::new();
    for target in ["appeared", "repo/parent", "data"] {
        let fixture = Fixture::new("repo", "repo").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let directory = root.directory(deadline(), &cancel).unwrap();
        let path = directory.native().canonical_path();
        fs::create_dir(path.join("parent")).unwrap();
        let DirectoryContext::NotExcluded(parent) = directory
            .select_directory(OsStr::new("parent"), deadline(), &cancel)
            .unwrap()
        else {
            panic!("fixture directory excluded");
        };
        let selected = parent
            .select_missing(
                &[OsStr::new("future"), OsStr::new("file")],
                deadline(),
                &cancel,
            )
            .unwrap()
            .unwrap();
        if target == "appeared" {
            fs::create_dir(path.join("parent/future")).unwrap();
        } else {
            fs::rename(
                fixture.scratch.join(target),
                fixture.scratch.join("original"),
            )
            .unwrap();
            fs::create_dir(fixture.scratch.join(target)).unwrap();
        }
        assert!(selected.recheck(deadline(), &cancel).is_err());
    }
}

#[test]
fn exact_missing_selection_requires_normal_components_and_the_existing_native_path_bound() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    assert!(directory.select_missing(&[], deadline(), &cancel).is_err());
    for name in ["", ".", "..", "/", "a/b", "native\0"] {
        for names in [
            vec![OsStr::new(name)],
            vec![OsStr::new("future"), OsStr::new(name)],
        ] {
            assert!(
                directory
                    .select_missing(&names, deadline(), &cancel)
                    .is_err()
            );
        }
    }
    let long = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    assert!(matches!(
        directory.select_missing(
            &[OsStr::new("future"), OsStr::new(&long)],
            deadline(),
            &cancel
        ),
        Err(MissingError::TooLong)
    ));
}

#[test]
fn exact_missing_selection_preserves_query_errors_cancellation_and_deadlines() {
    absence(Err(io::Error::from_raw_os_error(libc::ENOENT))).unwrap();
    for code in [
        libc::EIO,
        libc::EACCES,
        libc::ENOTDIR,
        libc::ELOOP,
        libc::ENAMETOOLONG,
    ] {
        assert!(
            matches!(absence(Err(io::Error::from_raw_os_error(code))), Err(MissingError::Io(error)) if error.raw_os_error() == Some(code))
        );
    }
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let selected = directory
        .select_missing(&[OsStr::new("missing")], deadline(), &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        selected.recheck(Instant::now(), &cancel),
        Err(MissingError::Context(ContextError::TimedOut))
    ));
    cancel.cancel();
    assert!(matches!(
        selected.recheck(deadline(), &cancel),
        Err(MissingError::Context(ContextError::Cancelled))
    ));
    assert!(matches!(
        directory.select_missing(&[OsStr::new("missing")], deadline(), &cancel),
        Err(MissingError::Context(ContextError::Cancelled))
    ));
}
