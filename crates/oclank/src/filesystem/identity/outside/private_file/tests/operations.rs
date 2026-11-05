use super::*;

#[test]
fn private_file_io_creates_exclusive_private_files_without_replacing_entries() {
    let fixture = Scratch::created("private-file-exclusive");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let selected = PrivateFile::create_new(&parent, OsStr::new("binding")).unwrap();
    assert_eq!(
        selected.file().metadata().unwrap().permissions().mode() & 0o7777,
        0o600
    );
    assert_eq!(selected.file().metadata().unwrap().len(), 0);
    assert_eq!(selected.file().stream_position().unwrap(), 0);
    let mut writer = selected.file();
    writer.write_all(b"private contents").unwrap();
    selected.recheck().unwrap();
    selected.sync_all().unwrap();
    selected.parent().sync_ancestors().unwrap();
    assert!(
        matches!(PrivateFile::create_new(&parent, OsStr::new("binding")), Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert_eq!(
        fs::read(parent.outside().canonical_path().join("binding")).unwrap(),
        b"private contents"
    );
    parent
        .create_private_child(OsStr::new("directory"))
        .unwrap();
    symlink("binding", parent.outside().canonical_path().join("link")).unwrap();
    symlink("missing", parent.outside().canonical_path().join("broken")).unwrap();
    for name in ["directory", "link", "broken"] {
        assert!(
            matches!(PrivateFile::create_new(&parent, OsStr::new(name)), Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
        );
    }
    let readonly = PrivateFile::open(&parent, OsStr::new("binding")).unwrap();
    readonly.sync_all().unwrap();
    assert_eq!(readonly.file().stream_position().unwrap(), 0);
}

#[test]
fn private_file_io_validates_before_creation_and_rechecks_the_installed_object() {
    let fixture = Scratch::created("private-file-create-guards");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    fs::set_permissions(
        parent.outside().canonical_path(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(PrivateFile::create_new(&parent, OsStr::new("new")).is_err());
    assert!(!parent.outside().canonical_path().join("new").exists());
    fs::set_permissions(
        parent.outside().canonical_path(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let result = PrivateFile::select(&parent, OsStr::new("new"), |directory, name| {
        let file = create_private(directory, name)?;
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
fn private_file_io_rechecks_sync_and_preserves_the_native_error() {
    for changed in ["mode", "links", "name", "parent"] {
        for fail_sync in [false, true] {
            let fixture = Scratch::created("private-file-sync");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                return;
            };
            let selected = PrivateFile::create_new(&parent, OsStr::new("binding")).unwrap();
            let path = parent.outside().canonical_path().join("binding");
            let called = Cell::new(false);
            let result = selected.sync_with(|file| {
                called.set(true);
                file.sync_all()?;
                match changed {
                    "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?,
                    "links" => fs::hard_link(&path, fixture.join("alias"))?,
                    "name" => {
                        fs::rename(&path, path.with_file_name("old"))?;
                        OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&path)?;
                    }
                    "parent" => fs::set_permissions(
                        parent.outside().canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )?,
                    _ => unreachable!(),
                }
                if fail_sync {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            assert!(called.get());
            if fail_sync {
                assert!(
                    matches!(result, Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
                );
            } else {
                assert!(result.is_err(), "{changed}");
            }
            let called = Cell::new(false);
            assert!(
                selected
                    .sync_with(|_| {
                        called.set(true);
                        Ok(())
                    })
                    .is_err()
            );
            assert!(!called.get());
        }
    }
}
