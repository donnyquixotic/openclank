use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::object_metadata::same_metadata;
use std::cell::Cell;
use std::os::fd::AsRawFd;

fn initial(parent: &NativeDirectory, name: &OsStr) -> InitialChild {
    let descriptor = open_entry(parent, name).unwrap();
    InitialChild {
        name: name.to_owned(),
        path: entry_path(parent.canonical_path(), name).unwrap(),
        metadata: rustix::fs::fstat(&descriptor).unwrap(),
        descriptor,
    }
}

#[test]
fn leaf_handoff_retains_the_initial_descriptor_raw_name_and_full_stamp() {
    let scratch = Scratch::created("initial-leaf-descriptor");
    let name = OsString::from_vec(b"leaf-\xff".to_vec());
    fs::write(scratch.join(&name), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let captured = initial(&parent, &name);
    let descriptor = captured.descriptor.as_raw_fd();
    let metadata = captured.metadata;
    let leaf = captured
        .bind_leaf(
            &parent,
            &kernel,
            VerificationControl::bounded(deadline(), &cancel),
        )
        .unwrap();
    let entry = leaf.0;
    assert_eq!(entry.descriptor.as_raw_fd(), descriptor);
    assert!(same_metadata(&entry.metadata, &metadata));
    assert_eq!(entry.name, name);
    assert_eq!(entry.path, scratch.join(&entry.name));
    assert!(Arc::ptr_eq(&entry.parent, &parent));
    assert!(std::ptr::eq(entry.kernel, std::ptr::from_ref(&kernel)));
    assert!(rustix::io::read(entry.descriptor(), &mut [0]).is_err());
}

#[test]
fn leaf_handoff_refuses_forged_initial_stamps_and_names_without_refreshing() {
    let scratch = Scratch::created("initial-leaf-stamp");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for fault in 0..11 {
        let mut captured = initial(&parent, OsStr::new("file"));
        match fault {
            0 => captured.metadata.st_dev ^= 1,
            1 => captured.metadata.st_ino ^= 1,
            2 => captured.metadata.st_mode ^= 0o200,
            3 => captured.metadata.st_uid ^= 1,
            4 => captured.metadata.st_gid ^= 1,
            5 => captured.metadata.st_nlink ^= 1,
            6 => captured.metadata.st_size ^= 1,
            7 => captured.metadata.st_mtime_nsec ^= 1,
            8 => captured.metadata.st_ctime_nsec ^= 1,
            9 => captured.path = scratch.join("other"),
            10 => captured.name = OsString::from("missing"),
            _ => unreachable!(),
        }
        assert!(matches!(
            captured.bind_leaf(
                &parent,
                &kernel,
                VerificationControl::bounded(deadline(), &cancel)
            ),
            Err(EntryError::Changed)
        ));
    }
}

#[test]
fn leaf_handoff_counts_each_initial_capture_and_complete_entry_owner_afresh() {
    fn queries(run: impl FnOnce(VerificationControl<'_>)) -> u64 {
        let cancel = CancellationToken::new();
        let n = Cell::new(0);
        let hook = || n.set(n.get() + 1);
        run(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ));
        n.get()
    }
    let scratch = Scratch::created("initial-leaf-cost");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let kernel = Procfs::open().unwrap();
    let entry = parent
        .select_entry(
            OsStr::new("file"),
            &kernel,
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap();
    let parent_queries = queries(|control| parent.recheck_controlled(control).unwrap());
    let owner_queries = queries(|control| {
        crate::filesystem::identity::entry::frame::recheck(&entry, control).unwrap();
    });
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        let actual = queries(|control| {
            assert!(matches!(
                parent.select_component_controlled(OsStr::new("file"), &kernel, control, || Ok(())),
                Ok(SelectedComponent::Leaf(_))
            ));
        });
        let opens = count.finish_counts().unwrap();
        assert_eq!(actual, parent_queries + 2 + owner_queries);
        assert_eq!(
            (opens.directories, opens.entries),
            (4 * parent.local_directory_opens() + 12, 2)
        );
    }
}
