use std::cell::Cell;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use super::*;
use crate::filesystem::identity::context::tests::{Fixture, deadline, observed};
use crate::filesystem::identity::context::{ContextObservation, RootContext};

pub(super) fn root(
    fixture: &Fixture,
) -> Result<Option<ContextObservation>, Box<dyn std::error::Error>> {
    let Some(origins) = fixture.origins(Path::new("data"))? else {
        return Ok(None);
    };
    match observed(origins)? {
        None => Ok(None),
        Some(RootContext::NotExcluded(root)) => Ok(Some(root)),
        Some(RootContext::Excluded) => Err(io::Error::other("fixture root excluded").into()),
    }
}

pub(super) fn selected<'parent, 'root>(
    result: Option<SelectedRegular<'parent, 'root>>,
) -> io::Result<SelectedRegular<'parent, 'root>> {
    match result {
        Some(file) => Ok(file),
        None => Err(io::Error::other("fixture file excluded")),
    }
}

#[test]
fn metadata_first_regular_uses_owned_readonly_reopen_and_exact_native_names() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    let name = OsStr::from_bytes(b"ordinary-\xff");
    fs::write(worktree.join(name), b"complete bytes").unwrap();
    fs::set_permissions(worktree.join(name), fs::Permissions::from_mode(0o644)).unwrap();
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(directory.select_regular(name, deadline(), &cancel).unwrap()).unwrap();
    assert_eq!(file.byte_len(), 14);
    fs::write(worktree.join("copy"), b"complete bytes").unwrap();
    let copy = select(&directory, OsStr::new("copy")).unwrap();
    require_same(
        &file.metadata,
        &file.metadata,
        VerificationControl::unbounded(),
    )
    .unwrap();
    assert!(matches!(
        require_same(&file.metadata, &copy, VerificationControl::unbounded()),
        Err(SelectionError::Changed)
    ));
    assert!(
        rustix::fs::fcntl_getfl(&file.metadata)
            .unwrap()
            .contains(OFlags::PATH | OFlags::NOFOLLOW)
    );
    assert!(
        rustix::io::fcntl_getfd(&file.metadata)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    let kernel = Procfs::open().unwrap();
    let bytes = file
        .with_reader(&kernel, deadline(), &cancel, |readable| {
            assert_ne!(readable.as_raw_fd(), file.metadata.as_raw_fd());
            assert_eq!(
                (rustix::fs::fcntl_getfl(&*readable).unwrap() & OFlags::ACCMODE),
                OFlags::RDONLY
            );
            assert!(
                rustix::io::fcntl_getfd(&*readable)
                    .unwrap()
                    .contains(rustix::io::FdFlags::CLOEXEC)
            );
            assert!(readable.write_all(b"forbidden").is_err());
            let mut bytes = Vec::new();
            readable.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .unwrap();
    assert_eq!(bytes, b"complete bytes");
    file.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn metadata_first_regular_refuses_links_kinds_and_secret_names_without_body_access() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::write(worktree.join("file"), b"body canary").unwrap();
    fs::hard_link(worktree.join("file"), worktree.join("alias")).unwrap();
    fs::create_dir(worktree.join("directory")).unwrap();
    symlink("file", worktree.join("link")).unwrap();
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    rustix::fs::mkfifoat(
        &directory.native().directory().0,
        "fifo",
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    for name in ["file", "alias"] {
        assert!(matches!(
            directory.select_regular(OsStr::new(name), deadline(), &cancel),
            Err(SelectionError::Profile(RegularFileError::MultipleLinks))
        ));
    }
    for name in ["directory", "link", "fifo"] {
        assert!(matches!(
            directory.select_regular(OsStr::new(name), deadline(), &cancel),
            Err(SelectionError::Profile(RegularFileError::WrongKind))
        ));
    }
    assert!(
        directory
            .select_regular(OsStr::new("absent"), deadline(), &cancel)
            .is_err()
    );
    for name in [".ssh", "cert.pem", ".ENV.secret"] {
        assert!(
            directory
                .select_regular(OsStr::new(name), deadline(), &cancel)
                .unwrap()
                .is_none()
        );
    }
    for name in ["", "..", "../file", "/file", "file\0"] {
        assert!(
            directory
                .select_regular(OsStr::new(name), deadline(), &cancel)
                .is_err()
        );
    }
}

#[test]
fn metadata_first_regular_original_name_cannot_be_replaced_or_raced_to_fifo() {
    let cancel = CancellationToken::new();
    for replacement in ["equal", "fifo", "link"] {
        let fixture = Fixture::new("repo", "repo").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let worktree = Path::new(fixture.discovery.worktree().recorded_path());
        fs::write(worktree.join("file"), b"original").unwrap();
        let directory = root.directory(deadline(), &cancel).unwrap();
        let file = selected(
            directory
                .select_regular(OsStr::new("file"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        fs::rename(worktree.join("file"), worktree.join("original")).unwrap();
        match replacement {
            "equal" => fs::write(worktree.join("file"), b"original").unwrap(),
            "fifo" => rustix::fs::mkfifoat(
                &directory.native().directory().0,
                "file",
                Mode::RUSR | Mode::WUSR,
            )
            .unwrap(),
            "link" => symlink("original", worktree.join("file")).unwrap(),
            _ => unreachable!(),
        }
        let read = Cell::new(false);
        assert!(
            file.with_reader(&Procfs::open().unwrap(), deadline(), &cancel, |_| {
                read.set(true);
                Ok(())
            })
            .is_err()
        );
        assert!(!read.get());
    }
}

#[test]
fn metadata_first_regular_rechecks_context_before_invoking_the_body_consumer() {
    let cancel = CancellationToken::new();
    for target in ["repo/parent", "data"] {
        let fixture = Fixture::new("repo", "repo").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let worktree = Path::new(fixture.discovery.worktree().recorded_path());
        fs::create_dir(worktree.join("parent")).unwrap();
        fs::write(worktree.join("parent/file"), b"original").unwrap();
        let directory = root.directory(deadline(), &cancel).unwrap();
        let super::super::DirectoryContext::NotExcluded(parent) = directory
            .select_directory(OsStr::new("parent"), deadline(), &cancel)
            .unwrap()
        else {
            panic!("fixture directory excluded");
        };
        let file = selected(
            parent
                .select_regular(OsStr::new("file"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        fs::rename(
            fixture.scratch.join(target),
            fixture.scratch.join("original"),
        )
        .unwrap();
        fs::create_dir(fixture.scratch.join(target)).unwrap();
        let read = Cell::new(false);
        assert!(
            file.with_reader(&Procfs::open().unwrap(), deadline(), &cancel, |_| {
                read.set(true);
                Ok(())
            })
            .is_err()
        );
        assert!(!read.get());
    }
}

#[test]
fn metadata_first_regular_discards_candidates_after_original_object_or_context_changes() {
    let cancel = CancellationToken::new();
    for change in 0..5 {
        let fixture = Fixture::new("repo", "repo").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let worktree = Path::new(fixture.discovery.worktree().recorded_path());
        fs::create_dir(worktree.join("parent")).unwrap();
        fs::write(worktree.join("parent/file"), b"original").unwrap();
        let directory = root.directory(deadline(), &cancel).unwrap();
        let super::super::DirectoryContext::NotExcluded(parent) = directory
            .select_directory(OsStr::new("parent"), deadline(), &cancel)
            .unwrap()
        else {
            panic!("fixture directory excluded");
        };
        let file = selected(
            parent
                .select_regular(OsStr::new("file"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        let result = file.with_reader(&Procfs::open().unwrap(), deadline(), &cancel, |readable| {
            let mut bytes = Vec::new();
            readable.read_to_end(&mut bytes)?;
            match change {
                0 => fs::hard_link(worktree.join("parent/file"), worktree.join("alias"))?,
                1 => fs::write(worktree.join("parent/file"), b"changed!")?,
                2 => fs::set_permissions(
                    worktree.join("parent/file"),
                    fs::Permissions::from_mode(0o400),
                )?,
                3 => {
                    fs::rename(worktree.join("parent"), worktree.join("old"))?;
                    fs::create_dir(worktree.join("parent"))?;
                    fs::write(worktree.join("parent/file"), b"original")?;
                }
                4 => {
                    fs::rename(
                        fixture.scratch.join("data"),
                        fixture.scratch.join("old-data"),
                    )?;
                    fs::create_dir(fixture.scratch.join("data"))?;
                }
                _ => unreachable!(),
            }
            Ok(bytes)
        });
        assert!(result.is_err());
    }
}

#[test]
fn metadata_first_regular_reopen_uses_original_fd_when_the_final_name_changes_during_open() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::write(worktree.join("file"), b"original").unwrap();
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let opened = Cell::new(false);
    let result = Procfs::open().unwrap().reopen_regular_raced(
        &file,
        deadline(),
        &cancel,
        || {
            fs::rename(worktree.join("file"), worktree.join("original")).unwrap();
            fs::write(worktree.join("file"), b"original").unwrap();
        },
        |readable| {
            require_same(&file.metadata, readable, VerificationControl::unbounded()).unwrap();
            let replacement = select(&directory, OsStr::new("file")).unwrap();
            assert!(matches!(
                require_same(readable, &replacement, VerificationControl::unbounded()),
                Err(SelectionError::Changed)
            ));
            opened.set(true);
        },
    );
    assert!(opened.get());
    assert!(matches!(result, Err(SelectionError::Changed)));
}

#[test]
fn metadata_first_regular_preserves_read_errors_and_honors_cancel_deadline() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::write(worktree.join("file"), b"original").unwrap();
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    let error = file
        .with_reader(&kernel, deadline(), &cancel, |_| {
            Err::<(), _>(io::Error::from_raw_os_error(libc::EIO).into())
        })
        .unwrap_err();
    assert!(matches!(error, SelectionError::Io(error) if error.raw_os_error() == Some(libc::EIO)));
    assert!(
        file.with_reader::<()>(&kernel, Instant::now(), &cancel, |_| panic!("expired read"))
            .is_err()
    );
    assert!(matches!(
        file.with_reader(&kernel, deadline(), &cancel, |_| {
            cancel.cancel();
            Ok(b"discarded candidate")
        }),
        Err(SelectionError::Context(ContextError::Cancelled))
    ));
    assert!(matches!(
        file.with_reader::<()>(&kernel, deadline(), &cancel, |_| panic!("cancelled read")),
        Err(SelectionError::Context(ContextError::Cancelled))
    ));
}

mod controls;

mod local_controls;
