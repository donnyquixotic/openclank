use super::*;

#[test]
fn private_file_location_requires_exact_native_name_and_retained_parent_proof() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("private-file-location");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let name = OsString::from_vec(b"binding-\xff".to_vec());
    let file = fixture_file(&parent, &name).unwrap();
    file.require_location(&Arc::clone(&parent), &name).unwrap();
    assert_eq!(file.file().stream_position().unwrap(), 0);
    for wrong in [
        OsStr::new("binding-�"),
        OsStr::new("pending"),
        OsStr::new("../binding"),
    ] {
        assert!(matches!(
            file.require_location(&parent, wrong),
            Err(PrivateFileError::Changed)
        ));
    }
    let reopened =
        PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture()).unwrap();
    assert!(matches!(
        file.require_location(&reopened, &name),
        Err(PrivateFileError::Changed)
    ));
    let other = parent.create_private_child(OsStr::new("other")).unwrap();
    assert!(matches!(
        file.require_location(&other, &name),
        Err(PrivateFileError::Changed)
    ));
    assert_eq!(file.file().stream_position().unwrap(), 0);
}

#[test]
fn private_file_location_rechecks_both_original_and_requested_namespace_evidence() {
    for change in ["file", "parent", "expected"] {
        let fixture = Scratch::created("private-file-location-changed");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let name = OsStr::new("binding");
        let file = fixture_file(&parent, name).unwrap();
        let expected = parent.create_private_child(OsStr::new("other")).unwrap();
        let path = match change {
            "file" => parent.outside().canonical_path().join(name),
            "parent" => parent.outside().canonical_path().to_owned(),
            _ => expected.outside().canonical_path().to_owned(),
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(
                file.require_location(
                    if change == "expected" {
                        &expected
                    } else {
                        &parent
                    },
                    name
                ),
                Err(PrivateFileError::Private(PrivateError::Protection(
                    ProtectionError::InsecureAccess
                )))
            ),
            "{change}"
        );
    }
}
