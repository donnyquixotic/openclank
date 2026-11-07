use super::*;
use crate::fixture::Scratch;
use rustix::fs::{Mode, OFlags};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn component_selection_directory_identity_survives_unrelated_content_changes() {
    let scratch = Scratch::created("component-directory");
    fs::create_dir(scratch.join("directory")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_component_with(
            OsStr::new("directory"),
            &kernel,
            deadline(),
            &cancel,
            || {
                fs::write(scratch.join("directory/unrelated"), b"unread fixture").unwrap();
                Ok(())
            },
        )
        .unwrap();
    let SelectedComponent::Directory(directory) = selected else {
        panic!("directory became a leaf")
    };
    assert_eq!(directory.canonical_path(), scratch.join("directory"));
    fs::write(scratch.join("directory/another"), b"unread fixture").unwrap();
    directory.recheck().unwrap();
    assert_eq!(
        require_kernel_name(
            &open_entry(&parent, OsStr::new("directory")).unwrap(),
            &scratch.join("other"),
            &kernel,
            VerificationControl::bounded(deadline(), &cancel)
        ),
        Err(EntryError::Changed)
    );
    let name = OsStr::new("directory");
    let descriptor = open_entry(&parent, name).unwrap();
    let initial = InitialChild {
        name: name.to_owned(),
        path: scratch.join("other"),
        metadata: rustix::fs::fstat(&descriptor).unwrap(),
        descriptor,
    };
    assert!(matches!(
        initial.bind_directory(
            &parent,
            &kernel,
            VerificationControl::bounded(deadline(), &cancel)
        ),
        Err(EntryError::Changed)
    ));
    for device in [false, true] {
        let name = OsStr::new("directory");
        let descriptor = open_entry(&parent, name).unwrap();
        let mut metadata = rustix::fs::fstat(&descriptor).unwrap();
        if device {
            metadata.st_dev ^= 1;
        } else {
            metadata.st_ino ^= 1;
        }
        let initial = InitialChild {
            name: name.to_owned(),
            path: entry_path(parent.canonical_path(), name).unwrap(),
            descriptor,
            metadata,
        };
        assert!(matches!(
            initial.bind_directory(
                &parent,
                &kernel,
                VerificationControl::bounded(deadline(), &cancel)
            ),
            Err(EntryError::Changed)
        ));
    }
}

#[test]
fn component_selection_retains_leaf_kinds_without_following_or_reading_them() {
    let scratch = Scratch::created("component-leaves");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    symlink("missing", scratch.join("alias")).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, scratch.join("fifo"), Mode::RUSR).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for (name, kind) in [
        ("file", FileType::RegularFile),
        ("alias", FileType::Symlink),
        ("fifo", FileType::Fifo),
    ] {
        let SelectedComponent::Leaf(leaf) = parent
            .select_component(OsStr::new(name), &kernel, deadline(), &cancel)
            .unwrap()
        else {
            panic!("leaf became a directory")
        };
        let entry = leaf.into_entry();
        assert_eq!(entry.kind(), kind);
        assert!(
            rustix::fs::fcntl_getfl(entry.descriptor())
                .unwrap()
                .contains(OFlags::PATH | OFlags::NOFOLLOW)
        );
        entry.recheck(deadline(), &cancel).unwrap();
    }
    let name = OsString::from_vec(b"native-\xff".to_vec());
    fs::write(scratch.join(&name), b"unread fixture").unwrap();
    let SelectedComponent::Leaf(leaf) = parent
        .select_component(&name, &kernel, deadline(), &cancel)
        .unwrap()
    else {
        panic!("native leaf became a directory")
    };
    assert_eq!(leaf.into_entry().entry_path(), scratch.join(name));
}

#[test]
fn component_selection_rejects_directory_and_same_byte_leaf_replacement_during_handoff() {
    let scratch = Scratch::created("component-replacement");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for directory in [false, true] {
        let name = if directory { "directory" } else { "file" };
        if directory {
            fs::create_dir(scratch.join(name)).unwrap();
        } else {
            fs::write(scratch.join(name), b"same bytes").unwrap();
        }
        let result =
            parent.select_component_with(OsStr::new(name), &kernel, deadline(), &cancel, || {
                fs::rename(scratch.join(name), scratch.join(format!("retained-{name}"))).unwrap();
                if directory {
                    fs::create_dir(scratch.join(name)).unwrap();
                } else {
                    fs::write(scratch.join(name), b"same bytes").unwrap();
                }
                Ok(())
            });
        assert!(matches!(result, Err(EntryError::Changed)));
    }
    fs::set_permissions(scratch.join("file"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        parent.select_component_with(OsStr::new("file"), &kernel, deadline(), &cancel, || {
            fs::set_permissions(scratch.join("file"), fs::Permissions::from_mode(0o400)).unwrap();
            Ok(())
        }),
        Err(EntryError::Changed)
    ));
}

#[test]
fn component_selection_loss_after_initial_capture_is_changed_not_initial_missing() {
    let scratch = Scratch::created("component-disappeared");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        parent.select_component_with(OsStr::new("file"), &kernel, deadline(), &cancel, || Err(
            EntryError::Storage
        )),
        Err(EntryError::Storage)
    ));
    assert!(matches!(
        parent.select_component(OsStr::new("missing"), &kernel, deadline(), &cancel),
        Err(EntryError::ChildMissing)
    ));
    fs::create_dir(scratch.join("directory")).unwrap();
    assert!(matches!(
        parent.select_component_with(
            OsStr::new("directory"),
            &kernel,
            deadline(),
            &cancel,
            || {
                fs::remove_dir(scratch.join("directory")).unwrap();
                Ok(())
            }
        ),
        Err(EntryError::Io(io::ErrorKind::NotFound))
    ));
    fs::create_dir(scratch.join("parent")).unwrap();
    let vanished = NativeDirectory::open(&scratch.join("parent")).unwrap();
    fs::remove_dir(scratch.join("parent")).unwrap();
    assert!(matches!(
        vanished.select_component(OsStr::new("missing"), &kernel, deadline(), &cancel),
        Err(EntryError::Io(io::ErrorKind::NotFound))
    ));
    assert!(matches!(
        parent.select_component_with(OsStr::new("file"), &kernel, deadline(), &cancel, || {
            fs::remove_file(scratch.join("file")).unwrap();
            Ok(())
        }),
        Err(EntryError::Changed)
    ));
    assert!(matches!(
        parent.select_component(OsStr::new(".."), &kernel, Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        parent.select_component(OsStr::new(".."), &kernel, deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
}

mod controls;
mod leaf;
