use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io::{Seek, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

pub(super) fn outside_base(
    fixture: &Scratch,
) -> Result<super::super::OutsideDirectory, super::super::OutsideError> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).map_err(IdentityError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(IdentityError::from)?;
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))?;
    let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias"))?;
    super::super::OutsideDirectory::open_existing(
        &fixture.join("data-alias"),
        &repository,
        &worktree,
    )
}

pub(super) fn namespace(
    base: &super::super::OutsideDirectory,
) -> Result<Option<Arc<PrivateDirectory>>, PrivateFileError> {
    let result = PrivateDirectory::create(base, OsStr::new("bindings"), InvocationUser::capture());
    let opened = base
        .open_child(OsStr::new("bindings"))
        .map_err(PrivateError::from)?;
    let kind = rustix::fs::fstatfs(&opened.native.directory().0)
        .map_err(io::Error::from)?
        .f_type;
    match result {
        Err(PrivateError::Protection(ProtectionError::UnsupportedProtection)) if kind != 0xef53 => {
            Ok(None)
        }
        result => result.map(Some).map_err(Into::into),
    }
}

fn fixture_file(
    parent: &Arc<PrivateDirectory>,
    name: &OsStr,
) -> Result<PrivateFile, PrivateFileError> {
    let _created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(parent.outside().canonical_path().join(name))?;
    PrivateFile::open(parent, name)
}

#[test]
fn private_file_selection_opens_readonly_without_reading_or_replacing_contents() {
    let fixture = Scratch::created("private-file-readonly");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
    let path = parent.outside().canonical_path().join("binding");
    fs::write(&path, b"untrusted original").unwrap();
    selected.recheck().unwrap();
    assert_eq!(selected.file().stream_position().unwrap(), 0);
    selected.parent().recheck().unwrap();
    let opened = PrivateFile::open(&parent, OsStr::new("binding")).unwrap();
    assert_eq!(opened.file().stream_position().unwrap(), 0);
    let mut reader_only = opened.file();
    assert!(reader_only.write_all(b"changed").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"untrusted original");
}

#[test]
fn private_file_selection_refuse_invalid_names_and_insecure_parents_before_open_io() {
    let fixture = Scratch::created("private-file-preconditions");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    for name in ["", ".", "..", "../outside", "one/two", "/outside"] {
        let called = Cell::new(false);
        assert!(
            PrivateFile::select(&parent, OsStr::new(name), |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected open").into())
            })
            .is_err()
        );
        assert!(!called.get(), "{name}");
    }
    fs::set_permissions(
        parent.outside().canonical_path(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let called = Cell::new(false);
    assert!(
        PrivateFile::select(&parent, OsStr::new("new"), |_, _| {
            called.set(true);
            Err(io::Error::other("unexpected open").into())
        })
        .is_err()
    );
    assert!(!called.get());
    assert!(!parent.outside().canonical_path().join("new").exists());
}

#[test]
fn private_file_selection_refuses_final_links_and_non_regular_slots() {
    let fixture = Scratch::created("private-file-kind");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    fixture_file(&parent, OsStr::new("real")).unwrap();
    parent
        .create_private_child(OsStr::new("directory"))
        .unwrap();
    let path = parent.outside().canonical_path();
    symlink("real", path.join("link")).unwrap();
    symlink("missing", path.join("broken")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(path.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    for name in ["link", "broken", "directory", "fifo"] {
        assert!(
            matches!(
                PrivateFile::open(&parent, OsStr::new(name)),
                Err(PrivateFileError::WrongKindOrSymlink)
            ),
            "{name}"
        );
    }
    assert!(
        matches!(PrivateFile::open(&parent, OsStr::new("missing")), Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
}

#[test]
fn private_file_selection_check_private_modes_and_hardlinks_without_reading_contents() {
    let fixture = Scratch::created("private-file-integrity");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
    let path = parent.outside().canonical_path().join("binding");
    fs::write(&path, b"untrusted contents").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        PrivateFile::open(&parent, OsStr::new("binding")),
        Err(PrivateFileError::Private(PrivateError::Protection(
            ProtectionError::InsecureAccess
        )))
    ));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    for name in ["repository/alias", "worktree/alias", "outside-alias"] {
        fs::hard_link(&path, fixture.join(name)).unwrap();
        assert!(matches!(
            PrivateFile::open(&parent, OsStr::new("binding")),
            Err(PrivateFileError::Private(PrivateError::Protection(
                ProtectionError::MultipleLinks
            )))
        ));
        fs::remove_file(fixture.join(name)).unwrap();
    }
    selected.recheck().unwrap();
    assert_eq!(selected.file().stream_position().unwrap(), 0);
}

#[test]
fn private_file_selection_reject_identical_byte_replacement_without_switching_objects() {
    let fixture = Scratch::created("private-file-replacement");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
    let path = parent.outside().canonical_path().join("binding");
    fs::write(&path, b"same").unwrap();
    fs::rename(&path, path.with_file_name("old")).unwrap();
    fixture_file(&parent, OsStr::new("binding")).unwrap();
    fs::write(&path, b"same").unwrap();
    assert!(matches!(selected.recheck(), Err(PrivateFileError::Changed)));
    assert_eq!(selected.file().stream_position().unwrap(), 0);
}

#[test]
fn private_file_selection_keep_original_namespace_and_repository_selections() {
    for changed in ["data-alias", "repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("private-file-original-alias");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
        fs::remove_file(fixture.join(changed)).unwrap();
        fs::create_dir(fixture.join(changed)).unwrap();
        assert!(selected.recheck().is_err(), "{changed}");
        let called = Cell::new(false);
        assert!(
            PrivateFile::select(&parent, OsStr::new("binding"), |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected open").into())
            })
            .is_err()
        );
        assert!(!called.get());
    }
}

#[test]
fn private_file_selection_recheck_missing_results_and_post_open_parent_changes() {
    for missing in [false, true] {
        let fixture = Scratch::created("private-file-open-error");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let result = PrivateFile::select(&parent, OsStr::new("missing"), |_, _| {
            fs::set_permissions(
                parent.outside().canonical_path(),
                fs::Permissions::from_mode(0o755),
            )?;
            let kind = if missing {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::PermissionDenied
            };
            Err(PrivateFileError::Io(kind.into()))
        });
        if missing {
            assert!(matches!(
                result,
                Err(PrivateFileError::Private(PrivateError::Protection(
                    ProtectionError::InsecureAccess
                )))
            ));
        } else {
            assert!(
                matches!(result, Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
            );
        }
    }
    let fixture = Scratch::created("private-file-open-parent-change");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let _fixture = fixture_file(&parent, OsStr::new("new")).unwrap();
    let result = PrivateFile::select(&parent, OsStr::new("new"), |directory, name| {
        let file = open_regular(directory, name)?;
        fs::set_permissions(
            parent.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        )?;
        Ok(file)
    });
    assert!(matches!(
        result,
        Err(PrivateFileError::Private(PrivateError::Protection(
            ProtectionError::InsecureAccess
        )))
    ));
    assert_eq!(
        fs::metadata(parent.outside().canonical_path().join("new"))
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn private_file_selection_prove_actual_target_containment_before_open() {
    let fixture = Scratch::created("private-file-target-containment");
    for name in ["repository", "worktree"] {
        fs::create_dir_all(fixture.join("data/bindings").join(name)).unwrap();
    }
    fs::set_permissions(
        fixture.join("data/bindings"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("data/bindings/repository")).unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("data/bindings/worktree")).unwrap();
    let base = super::super::OutsideDirectory::open_existing(
        &fixture.join("data"),
        &repository,
        &worktree,
    )
    .unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    for name in ["repository", "worktree"] {
        let called = Cell::new(false);
        assert!(matches!(
            PrivateFile::select(&parent, OsStr::new(name), |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected open").into())
            }),
            Err(PrivateFileError::Private(PrivateError::Outside(
                super::super::OutsideError::InsideRepository
            )))
        ));
        assert!(!called.get());
        assert!(PrivateFile::open(&parent, OsStr::new(name)).is_err());
    }
}

#[test]
fn private_file_selection_preserve_native_filename_bytes() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("private-file-native");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let name = OsString::from_vec(b"binding-\xff".to_vec());
    let selected = fixture_file(&parent, &name).unwrap();
    fixture_file(&parent, OsStr::new("binding-�")).unwrap();
    selected.recheck().unwrap();
    PrivateFile::open(&parent, &name)
        .unwrap()
        .recheck()
        .unwrap();
}

#[test]
fn private_file_selection_rechecks_a_parent_after_missing_during_the_acquisition_recheck() {
    for changed in ["mode", "data-alias", "repository-alias", "worktree-alias"] {
        for missing in [false, true] {
            let fixture = Scratch::created("private-file-recheck-missing");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                return;
            };
            let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
            let called = Cell::new(false);
            let result = selected.recheck_with(|_, _| {
                called.set(true);
                if changed == "mode" {
                    fs::set_permissions(
                        parent.outside().canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )?;
                } else {
                    fs::remove_file(fixture.join(changed))?;
                    fs::create_dir(fixture.join(changed))?;
                }
                let kind = if missing {
                    io::ErrorKind::NotFound
                } else {
                    io::ErrorKind::PermissionDenied
                };
                Err(PrivateFileError::Io(kind.into()))
            });
            assert!(called.get());
            if missing {
                assert!(matches!(result, Err(PrivateFileError::Private(_))));
            } else {
                assert!(
                    matches!(result, Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
                );
            }
            assert_eq!(selected.file().stream_position().unwrap(), 0);
        }
    }
}

#[test]
fn private_file_selection_never_reports_a_retained_objects_disappearance_as_initial_absence() {
    for acquiring in [false, true] {
        let fixture = Scratch::created("private-file-retained-missing");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let selected = fixture_file(&parent, OsStr::new("binding")).unwrap();
        let path = parent.outside().canonical_path().join("binding");
        if acquiring {
            let result = PrivateFile::select(&parent, OsStr::new("binding"), |directory, name| {
                let file = open_regular(directory, name)?;
                fs::remove_file(&path)?;
                Ok(file)
            });
            assert!(matches!(result, Err(PrivateFileError::Changed)));
        } else {
            fs::remove_file(&path).unwrap();
            assert!(matches!(selected.recheck(), Err(PrivateFileError::Changed)));
        }
        parent.recheck().unwrap();
        assert!(
            matches!(PrivateFile::open(&parent, OsStr::new("binding")), Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
        );
        assert_eq!(selected.file().stream_position().unwrap(), 0);
    }
}

mod operations;

mod location;

mod frame;

#[test]
fn private_file_exclusive_creation_charges_each_call_its_worst_case_attempts() {
    use crate::filesystem::identity::directory_open::counter::{
        CAP_STD_NAME_ATTEMPTS, OpenCountScope,
    };

    let scratch = Scratch::created("private-file-creation-count");
    let directory = Directory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    create_private(&directory, OsStr::new("created")).unwrap();
    assert!(create_private(&directory, OsStr::new("created")).is_err());
    let counts = scope.finish_counts().unwrap();
    assert_eq!(
        (counts.directories, counts.entries),
        (0, 2 * CAP_STD_NAME_ATTEMPTS)
    );
}
