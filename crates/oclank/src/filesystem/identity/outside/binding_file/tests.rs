use std::cell::Cell;
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::fixture::Scratch;

fn parent(fixture: &Scratch) -> Result<Arc<OutsideDirectory>, OutsideError> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).map_err(IdentityError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(IdentityError::from)?;
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))?;
    let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias"))?;
    OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)
        .map(Arc::new)
}

#[test]
fn checked_binding_files_bound_untrusted_bytes_and_keep_read_only_syncable_objects() {
    let fixture = Scratch::created("binding-file-bounds");
    let parent = parent(&fixture).unwrap();
    let path = fixture.join("data/binding");
    for length in [
        0,
        MAX_REPOSITORY_BINDING_BYTES - 1,
        MAX_REPOSITORY_BINDING_BYTES,
        MAX_REPOSITORY_BINDING_BYTES + 1,
        MAX_REPOSITORY_BINDING_BYTES + 2,
    ] {
        let bytes = vec![b'x'; length];
        fs::write(&path, &bytes).unwrap();
        let result = BindingFile::open(&parent, OsStr::new("binding"));
        if length > MAX_REPOSITORY_BINDING_BYTES {
            assert!(matches!(result, Err(BindingFileError::TooLarge)));
            let mut file = File::open(&path).unwrap();
            assert!(matches!(
                read_bytes(&mut file),
                Err(BindingFileError::TooLarge)
            ));
            assert_eq!(
                file.stream_position().unwrap(),
                MAX_REPOSITORY_BINDING_BYTES as u64 + 1
            );
        } else {
            let mut selected = result.unwrap();
            assert_eq!(selected.bytes(), bytes);
            selected.recheck().unwrap();
            selected.sync_all().unwrap();
            assert!(selected.file.write_all(b"changed").is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}

#[test]
fn checked_binding_files_refuse_escape_links_and_non_regular_entries() {
    let fixture = Scratch::created("binding-file-no-follow");
    let parent = parent(&fixture).unwrap();
    fs::write(fixture.join("data/regular"), b"original").unwrap();
    symlink("regular", fixture.join("data/link")).unwrap();
    symlink("missing", fixture.join("data/broken")).unwrap();
    fs::create_dir(fixture.join("data/directory")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(fixture.join("data/fifo"))
            .status()
            .unwrap()
            .success()
    );
    for name in [
        "",
        ".",
        "..",
        "../data/regular",
        "/regular",
        "directory/regular",
        "link",
        "broken",
        "directory",
        "fifo",
        "missing",
    ] {
        assert!(
            BindingFile::open(&parent, OsStr::new(name)).is_err(),
            "{name}"
        );
    }
    assert_eq!(fs::read(fixture.join("data/regular")).unwrap(), b"original");
}

#[test]
fn checked_binding_files_refuse_a_replacement_even_with_identical_bytes() {
    let fixture = Scratch::created("binding-file-object");
    let parent = parent(&fixture).unwrap();
    let path = fixture.join("data/binding");
    fs::write(&path, b"original").unwrap();
    let mut selected = BindingFile::open(&parent, OsStr::new("binding")).unwrap();
    fs::rename(&path, fixture.join("data/old")).unwrap();
    fs::write(&path, b"original").unwrap();
    assert!(matches!(selected.recheck(), Err(BindingFileError::Changed)));
    assert_eq!(selected.bytes(), b"original");
}

#[test]
fn checked_binding_files_rewind_and_refuse_in_place_changes_or_growth() {
    for replacement in [
        b"different".to_vec(),
        Vec::new(),
        vec![b'x'; MAX_REPOSITORY_BINDING_BYTES + 1],
    ] {
        let fixture = Scratch::created("binding-file-bytes");
        let parent = parent(&fixture).unwrap();
        let path = fixture.join("data/binding");
        fs::write(&path, b"original!").unwrap();
        let mut selected = BindingFile::open(&parent, OsStr::new("binding")).unwrap();
        selected.recheck().unwrap();
        selected.recheck().unwrap();
        fs::write(&path, &replacement).unwrap();
        if replacement.len() > MAX_REPOSITORY_BINDING_BYTES {
            assert!(matches!(
                selected.recheck(),
                Err(BindingFileError::TooLarge)
            ));
        } else {
            assert!(matches!(selected.recheck(), Err(BindingFileError::Changed)));
        }
        assert_eq!(selected.bytes(), b"original!");
    }
}

#[test]
fn checked_binding_files_refuse_changed_parent_selections_before_sync_io() {
    for changed in ["data-alias", "repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("binding-file-before-sync");
        let parent = parent(&fixture).unwrap();
        fs::write(fixture.join("data/binding"), b"original").unwrap();
        let mut selected = BindingFile::open(&parent, OsStr::new("binding")).unwrap();
        fs::remove_file(fixture.join(changed)).unwrap();
        fs::create_dir(fixture.join(changed)).unwrap();
        assert!(BindingFile::open(&parent, OsStr::new("binding")).is_err());
        let called = Cell::new(false);
        assert!(
            selected
                .sync_with(|_| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
        );
        assert!(!called.get(), "{changed}");
    }
}

#[test]
fn checked_binding_files_recheck_after_sync_and_preserve_the_original_io_error() {
    for changed in [
        "bytes",
        "name",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        for fail_sync in [false, true] {
            let fixture = Scratch::created("binding-file-after-sync");
            let parent = parent(&fixture).unwrap();
            let path = fixture.join("data/binding");
            fs::write(&path, b"original").unwrap();
            let mut selected = BindingFile::open(&parent, OsStr::new("binding")).unwrap();
            let called = Cell::new(false);
            let result = selected.sync_with(|file| {
                called.set(true);
                file.sync_all()?;
                match changed {
                    "bytes" => fs::write(&path, b"modified")?,
                    "name" => {
                        fs::rename(&path, fixture.join("data/old"))?;
                        fs::write(&path, b"original")?;
                    }
                    alias => {
                        fs::remove_file(fixture.join(alias))?;
                        fs::create_dir(fixture.join(alias))?;
                    }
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
                    matches!(result, Err(BindingFileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
                );
            } else {
                assert!(result.is_err(), "{changed}");
            }
            assert_eq!(selected.bytes(), b"original");
        }
    }
}

#[test]
fn checked_binding_files_preserve_native_filename_bytes_without_lossy_substitution() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("binding-file-native");
    let parent = parent(&fixture).unwrap();
    let name = OsString::from_vec(b"binding-\xff".to_vec());
    let path = fixture.join("data").join(&name);
    fs::write(fixture.join("data/binding-�"), b"wrong object").unwrap();
    match fs::write(&path, b"native object") {
        Ok(()) => {
            let mut selected = BindingFile::open(&parent, &name).unwrap();
            assert_eq!(selected.bytes(), b"native object");
            selected.sync_all().unwrap();
            fs::write(fixture.join("data/binding-�"), b"another wrong object").unwrap();
            selected.recheck().unwrap();
            fs::write(&path, b"native change").unwrap();
            assert!(matches!(selected.recheck(), Err(BindingFileError::Changed)));
        }
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(BindingFile::open(&parent, &name).is_err());
        }
    }
}
