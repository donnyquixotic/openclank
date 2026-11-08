use crate::filesystem::identity::native::{
    fixture_local_opens, fixture_local_queries, fixture_metadata_enabled,
};
fn local_queries() -> u64 {
    u64::try_from(fixture_local_queries()).unwrap()
}
fn local_opens() -> u64 {
    u64::try_from(fixture_local_opens()).unwrap()
}
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;

#[test]
fn component_controls_cover_every_native_query_in_both_original_handoff_branches() {
    let scratch = Scratch::created("component-controls");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    for (name, total, opens, directory) in [
        (
            "directory",
            (10 * local_queries() + 174 + 2 * u64::from(fixture_metadata_enabled())),
            (10 * local_opens() + 20),
            true,
        ),
        (
            "file",
            (4 * local_queries() + 117),
            (4 * local_opens() + 12),
            false,
        ),
    ] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        let selected = parent
            .select_component_controlled(OsStr::new(name), &kernel, control, || {
                assert_eq!(queries.get(), (2 * local_queries() + 2));
                Ok(())
            })
            .unwrap();
        assert_eq!(
            matches!(selected, SelectedComponent::Directory(_)),
            directory
        );
        assert_eq!(queries.get(), total);
        assert_eq!(scope.finish().unwrap(), opens);
        for cancel_at in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0_u64);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == cancel_at {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
            assert!(matches!(
                parent.select_component_controlled(OsStr::new(name), &kernel, control, || Ok(())),
                Err(EntryError::Cancelled)
            ));
            assert_eq!(queries.get(), cancel_at);
        }
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(
            parent.select_component(OsStr::new(name), &kernel, Instant::now(), &cancel),
            Err(EntryError::TimedOut)
        ));
        cancel.cancel();
        assert!(matches!(
            parent.select_component(OsStr::new(name), &kernel, deadline(), &cancel),
            Err(EntryError::Cancelled)
        ));
        assert_eq!(scope.finish().unwrap(), 0);
    }
}

#[test]
fn component_controls_withhold_both_handoffs_after_expiry_at_the_actual_final_query() {
    let scratch = Scratch::created("component-controls-deadline");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    for (name, final_query) in [
        (
            "directory",
            (10 * local_queries() + 174 + 2 * u64::from(fixture_metadata_enabled())),
        ),
        ("file", (4 * local_queries() + 117)),
    ] {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == final_query {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
        assert!(matches!(
            parent.select_component_controlled(OsStr::new(name), &kernel, control, || Ok(())),
            Err(EntryError::TimedOut)
        ));
        assert_eq!(queries.get(), final_query);
    }
}

#[test]
fn component_controls_preserve_actual_lookup_stage_failures_before_cancellation() {
    for (name, fails_at, expected) in [
        (
            "missing",
            (2 * local_queries() + 1),
            EntryError::ChildMissing,
        ),
        (
            "directory",
            (2 * local_queries() + 3),
            EntryError::Io(io::ErrorKind::NotFound),
        ),
        ("file", (3 * local_queries() + 32), EntryError::Changed),
    ] {
        let scratch = Scratch::created("component-controls-errors");
        fs::create_dir(scratch.join("directory")).unwrap();
        fs::write(scratch.join("file"), b"unread fixture").unwrap();
        let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if name == "file" && queries.get() + 1 == fails_at {
                fs::remove_file(scratch.join(name)).unwrap();
            }
            if queries.get() == fails_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = parent.select_component_controlled(OsStr::new(name), &kernel, control, || {
            assert_eq!(queries.get(), (2 * local_queries() + 2));
            match name {
                "directory" => fs::remove_dir(scratch.join(name)).unwrap(),
                "file" => {}
                _ => panic!("failed initial lookup reached callback"),
            }
            Ok(())
        });
        assert!(matches!(result, Err(error) if error == expected));
        assert!(cancel.is_cancelled());
        assert_eq!(queries.get(), fails_at);
    }
}

#[test]
fn component_controls_preserve_after_metadata_callback_failure_priority() {
    let scratch = Scratch::created("component-controls-callback");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    for name in ["directory", "file"] {
        for fails in [false, true] {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0_u64);
            let hook = || queries.set(queries.get() + 1);
            let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
            let result =
                parent.select_component_controlled(OsStr::new(name), &kernel, control, || {
                    assert_eq!(queries.get(), (2 * local_queries() + 2));
                    cancel.cancel();
                    if fails {
                        Err(EntryError::Storage)
                    } else {
                        Ok(())
                    }
                });
            let expected = if fails {
                EntryError::Storage
            } else {
                EntryError::Cancelled
            };
            assert!(matches!(result, Err(error) if error == expected));
            assert_eq!(queries.get(), (2 * local_queries() + 2));
        }
    }
}
