use super::*;
use crate::filesystem::identity::procfs::Procfs;
use crate::fixture::Scratch;
use std::error::Error;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}

#[test]
fn system_path_metadata_retains_actual_single_link_git_and_missing_system_slot() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = SystemPathMetadata::open(
        literal(Path::new("/usr/bin/git")),
        &kernel,
        deadline(),
        &cancel,
    )
    .unwrap();
    assert_eq!(selected.source().as_str(), "/usr/bin/git");
    assert_eq!(selected.canonical_path(), Some(Path::new("/usr/bin/git")));
    selected.require_read_safe(deadline(), &cancel).unwrap();
    assert_eq!(
        selected.directories.len(),
        selected.original.graph().directories.len() + 1
    );
    let scratch = Scratch::created("system-missing-slot");
    let intended = Path::new("/bin")
        .join(scratch.file_name().unwrap())
        .join("missing-child");
    let missing =
        SystemPathMetadata::open(literal(&intended), &kernel, deadline(), &cancel).unwrap();
    assert_eq!(missing.source().as_str(), intended.to_str().unwrap());
    assert_eq!(missing.canonical_path(), None);
    missing.require_read_safe(deadline(), &cancel).unwrap();
    let OriginalPath::Missing(path) = &missing.original else {
        panic!("missing slot became present");
    };
    assert_eq!(path.existing_parent(), Path::new("/usr/bin"));
    assert_eq!(path.unresolved_suffix(), "missing-child");
}

#[test]
fn system_path_metadata_refuses_user_writable_paths_and_broken_aliases() {
    let scratch = Scratch::created("system-path-refusal");
    std::fs::write(scratch.join("program"), b"unread executable fixture").unwrap();
    std::fs::set_permissions(
        scratch.join("program"),
        std::fs::Permissions::from_mode(0o111),
    )
    .unwrap();
    symlink("missing", scratch.join("dangling")).unwrap();
    symlink("loop", scratch.join("loop")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        SystemPathMetadata::open(literal(Path::new("/usr/bin")), &kernel, deadline(), &cancel),
        Err(SystemPathError::Present(PresentPathError::Endpoint(
            KernelTargetError::Metadata(_)
        )))
    ));
    assert!(matches!(
        SystemPathMetadata::open(
            literal(&scratch.join("dangling")),
            &kernel,
            deadline(),
            &cancel
        ),
        Err(SystemPathError::Missing(MissingPathError::BrokenLink))
    ));
    for name in ["program", "missing/child", "dangling", "loop"] {
        assert!(
            SystemPathMetadata::open(literal(&scratch.join(name)), &kernel, deadline(), &cancel)
                .is_err()
        );
    }
}

#[test]
fn system_path_metadata_checks_native_final_owner_mode_links_and_kind() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = PresentPath::open(
        literal(Path::new("/usr/bin/git")),
        &kernel,
        deadline(),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        check_file_with_queries(
            &path,
            deadline(),
            &cancel,
            |fd| Ok(rustix::fs::fstat(fd).map_err(io::Error::from)?),
            |fd| {
                assert_eq!(rustix::fs::fstatfs(fd).unwrap().f_type, 0xef53);
                Ok(0)
            }
        ),
        Err(SystemPathError::UnsupportedFile)
    );
    for fault in 0..6 {
        let error = check_file_with(&path, deadline(), &cancel, |fd| {
            let mut stat = rustix::fs::fstat(fd).map_err(io::Error::from)?;
            match fault {
                0 => stat.st_uid = 1,
                1 => stat.st_mode |= 0o020,
                2 => stat.st_mode |= 0o002,
                3 => stat.st_nlink = 2,
                4 => stat.st_mode &= !0o111,
                5 => stat.st_mode = FileType::Directory.as_raw_mode(),
                _ => unreachable!(),
            }
            Ok(stat)
        })
        .unwrap_err();
        assert_eq!(
            error,
            match fault {
                0..=2 => SystemPathError::FileAccess,
                3..=4 => SystemPathError::FileLinksOrExecute,
                5 => SystemPathError::UnsupportedFile,
                _ => unreachable!(),
            }
        );
    }
}

#[test]
fn system_path_metadata_preserves_native_alias_owner_and_set_id_read_restriction() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path =
        PresentPath::open(literal(Path::new("/bin/git")), &kernel, deadline(), &cancel).unwrap();
    assert!(!path.graph.links.is_empty());
    assert!(matches!(
        SystemPathMetadata::open_with(
            literal(Path::new("/bin/git")),
            &kernel,
            deadline(),
            &cancel,
            || {},
            |metadata| {
                assert_eq!(metadata.owner_uid(), 0);
                1
            }
        ),
        Err(SystemPathError::LinkOwner)
    ));
    check_links(&path.graph, SymlinkMetadata::owner_uid).unwrap();
    assert_eq!(
        check_links(&path.graph, |metadata| {
            assert_eq!(metadata.owner_uid(), 0);
            1
        }),
        Err(SystemPathError::LinkOwner)
    );
    let selected = SystemPathMetadata::open(
        literal(Path::new("/usr/bin/sudo")),
        &kernel,
        deadline(),
        &cancel,
    )
    .unwrap();
    selected.recheck(deadline(), &cancel).unwrap();
    assert_eq!(
        selected.require_read_safe(deadline(), &cancel),
        Err(SystemPathError::SetIdRead)
    );
}

#[test]
fn system_path_metadata_rechecks_original_mode_and_cancellation_boundaries() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let source = literal(Path::new("/usr/bin/git"));
    let mut selected = SystemPathMetadata::open(source, &kernel, deadline(), &cancel).unwrap();
    let mut checked = 0;
    let count = selected.directories.len();
    assert_eq!(
        selected.recheck_with_directories(deadline(), &cancel, |directory| {
            directory.recheck(deadline(), &cancel)?;
            checked += 1;
            if checked == count {
                Err(SystemDirectoryError::Changed)
            } else {
                Ok(())
            }
        }),
        Err(SystemPathError::Directory(SystemDirectoryError::Changed))
    );
    assert_eq!(checked, count);
    let OriginalPath::Present { mode, .. } = &mut selected.original else {
        panic!("native program missing");
    };
    *mode ^= 0o4000;
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(SystemPathError::Changed)
    );
    assert!(matches!(
        SystemPathMetadata::open(source, &kernel, Instant::now(), &cancel),
        Err(SystemPathError::Present(_))
    ));
    assert!(
        SystemPathMetadata::open_with(
            source,
            &kernel,
            deadline(),
            &cancel,
            || cancel.cancel(),
            SymlinkMetadata::owner_uid
        )
        .is_err()
    );
    assert!(SystemPathMetadata::open(source, &kernel, deadline(), &cancel).is_err());
}

#[test]
fn system_path_metadata_keeps_fixed_native_error_causes_without_input_text() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = PresentPath::open(
        literal(Path::new("/usr/bin/git")),
        &kernel,
        deadline(),
        &cancel,
    )
    .unwrap();
    let error = check_file_with(&path, deadline(), &cancel, |_| {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "secret-canary-path").into())
    })
    .unwrap_err();
    assert_eq!(error, SystemPathError::Io(io::ErrorKind::PermissionDenied));
    let mut cause: Option<&dyn Error> = Some(&error);
    while let Some(error) = cause {
        assert!(!error.to_string().contains("secret-canary"));
        assert!(!format!("{error:?}").contains("secret-canary"));
        cause = error.source();
    }
}
