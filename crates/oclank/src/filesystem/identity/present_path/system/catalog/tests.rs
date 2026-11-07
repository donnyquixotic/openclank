use super::*;
use crate::filesystem::identity::system_directory::SystemDirectoryError;
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

pub(super) fn refuses_known_writable_fixture(kernel: &Procfs, cancel: &CancellationToken) -> bool {
    let writable = ["/", "/usr", "/usr/local", "/usr/local/bin", "/usr/bin"]
        .into_iter()
        .find(|path| match std::fs::metadata(path) {
            Ok(metadata) => {
                metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 != 0
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => panic!("system fixture metadata failed: {error}"),
        });
    let Some(path) = writable else {
        return false;
    };
    assert!(
        std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none(),
        "required complete native installation fixture has a non-owner-writable ancestor: {path}"
    );
    assert!(matches!(
        InstallationCatalog::collect(kernel, &[], deadline(), cancel),
        Err(CatalogError::Native(SystemPathError::Directory(
            SystemDirectoryError::InsecureAccess
        )))
    ));
    writeln!(io::stderr().lock(), "native installation fixture: verified InsecureAccess refusal at {path}; complete positive requires a protected installation").unwrap();
    true
}

#[test]
fn installation_catalog_checks_complete_supported_fixture_or_exact_writable_ancestor_refusal() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    if refuses_known_writable_fixture(&kernel, &cancel) {
        return;
    }
    let mut catalog = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    assert_eq!(catalog.slots().len(), 69);
    for (record, planned) in catalog.slots().iter().zip(installation_plan::slots()) {
        assert_eq!(record.slot(), planned);
        assert_eq!(
            record.observation().source().as_str(),
            planned.literal().unwrap().as_str()
        );
        assert_eq!(
            record.object.is_some(),
            record.observation().canonical_path().is_some()
        );
    }
    let git = catalog
        .slots()
        .iter()
        .find(|record| record.slot.literal().unwrap().as_str() == "/usr/bin/git")
        .unwrap();
    assert_eq!(
        git.observation().canonical_path(),
        Some(Path::new("/usr/bin/git"))
    );
    assert!(git.object.is_some());
    let OriginalPath::Present { path, .. } = &git.observation.original else {
        panic!("native Git missing");
    };
    let native = rustix::fs::fstat(path.final_entry.descriptor()).unwrap();
    assert_eq!(
        git.object,
        Some(ObjectId {
            device: native.st_dev,
            inode: native.st_ino
        })
    );
    assert!(catalog.slots().iter().any(|record| record.object.is_none()));
    catalog.recheck(deadline(), &cancel).unwrap();
    let changed = catalog
        .slots
        .iter_mut()
        .find_map(|record| record.object.as_mut())
        .unwrap();
    changed.inode ^= 1;
    assert_eq!(
        catalog.recheck(deadline(), &cancel),
        Err(CatalogError::Changed)
    );
}

#[test]
fn installation_catalog_rejects_configured_roots_and_stopped_operations_before_queries() {
    let cancel = CancellationToken::new();
    for root in ["/usr/bin", "/untrusted/root"] {
        let result = InstallationCatalog::collect_with(
            &[PathBuf::from(root)],
            deadline(),
            &cancel,
            |_| panic!("configured root triggered a slot query"),
            || panic!("configured root produced a catalog"),
        );
        assert!(matches!(result, Err(CatalogError::UnsupportedBuiltinRoots)));
    }
    assert!(matches!(
        InstallationCatalog::collect_with(
            &[],
            Instant::now(),
            &cancel,
            |_| panic!("expired operation queried a slot"),
            || panic!("expired operation produced a catalog")
        ),
        Err(CatalogError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        InstallationCatalog::collect_with(
            &[],
            deadline(),
            &cancel,
            |_| panic!("cancelled operation queried a slot"),
            || panic!("cancelled operation produced a catalog")
        ),
        Err(CatalogError::Cancelled)
    ));
}

#[test]
fn installation_catalog_late_native_failure_and_closing_cancellation_return_no_partial_catalog() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    if refuses_known_writable_fixture(&kernel, &cancel) {
        return;
    }
    let mut seen = 0;
    let result = InstallationCatalog::collect_with(
        &[],
        deadline(),
        &cancel,
        |slot| {
            seen += 1;
            let observation =
                SystemPathMetadata::open(slot.literal()?, &kernel, deadline(), &cancel)?;
            if seen == 69 {
                Err(CatalogError::Storage)
            } else {
                Ok(observation)
            }
        },
        || {},
    );
    assert_eq!(seen, 69);
    assert!(matches!(result, Err(CatalogError::Storage)));
    let result = InstallationCatalog::collect_with(
        &[],
        deadline(),
        &cancel,
        |slot| {
            Ok(SystemPathMetadata::open(
                slot.literal()?,
                &kernel,
                deadline(),
                &cancel,
            )?)
        },
        || cancel.cancel(),
    );
    assert!(matches!(result, Err(CatalogError::Cancelled)));
}

#[test]
fn installation_catalog_filename_recipe_has_only_the_which_exception() {
    for slot in installation_plan::slots() {
        let program = slot.program();
        require_filename(program, &Path::new("/checked").join(program.name())).unwrap();
        for unsupported in [
            "rustup",
            "busybox",
            "coreutils",
            "git-version",
            "which.debianutils",
        ] {
            let actual = require_filename(program, &Path::new("/checked").join(unsupported));
            if program == Program::Which && unsupported == "which.debianutils" {
                assert_eq!(actual, Ok(()));
            } else {
                assert_eq!(actual, Err(CatalogError::UnsupportedBuiltinInstallation));
            }
        }
    }
}

#[test]
fn installation_catalog_refuses_wrong_slot_association_and_cross_program_physical_identity() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let slot = installation_plan::slots()
        .find(|slot| slot.literal().unwrap().as_str() == "/usr/bin/git")
        .unwrap();
    let observation =
        SystemPathMetadata::open(slot.literal().unwrap(), &kernel, deadline(), &cancel).unwrap();
    let object = validate(slot, &observation, deadline(), &cancel).unwrap();
    assert_eq!(
        validate_with_read(slot, &observation, deadline(), &cancel, |observation| {
            observation.require_read_safe(deadline(), &cancel)?;
            Err(SystemPathError::SetIdRead)
        }),
        Err(CatalogError::Native(SystemPathError::SetIdRead))
    );
    assert!(object.is_some());
    let slots = [ObservedSlot {
        slot,
        observation,
        object,
    }];
    assert_eq!(
        require_distinct_programs(&slots, Program::Git, object),
        Ok(())
    );
    assert_eq!(
        require_distinct_programs(&slots, Program::Ls, object),
        Err(CatalogError::UnsupportedBuiltinInstallation)
    );
    assert_eq!(require_distinct_programs(&slots, Program::Ls, None), Ok(()));
    let wrong_slot = installation_plan::slots()
        .find(|slot| slot.literal().unwrap().as_str() == "/usr/bin/ls")
        .unwrap();
    assert_eq!(
        validate(wrong_slot, &slots[0].observation, deadline(), &cancel),
        Err(CatalogError::Changed)
    );
    assert!(
        matches!(slots[0].observation.canonical_path().and_then(Path::file_name), Some(name) if name == OsStr::new("git"))
    );
}

#[test]
fn installation_catalog_shares_one_original_root_per_attempt_and_retains_every_slot() {
    use std::sync::Arc;
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    if refuses_known_writable_fixture(&kernel, &cancel) {
        return;
    }
    let first = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    let root = &first.slots[0].observation.original.graph().root;
    for (record, planned) in first.slots.iter().zip(installation_plan::slots()) {
        assert!(Arc::ptr_eq(root, &record.observation.original.graph().root));
        assert_eq!(record.slot, planned);
        assert_eq!(
            record.observation.source().as_str(),
            planned.literal().unwrap().as_str()
        );
        assert_eq!(
            record.observation.canonical_path().is_some(),
            record.object.is_some()
        );
    }
    first.recheck(deadline(), &cancel).unwrap();
    let second = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    assert!(!Arc::ptr_eq(
        root,
        &second.slots[0].observation.original.graph().root
    ));
    assert_eq!(first.slots.len(), 69);
    assert_eq!(second.slots.len(), 69);
}

#[test]
fn installation_catalog_rejects_inputs_and_stops_before_lazy_root_capture() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        InstallationCatalog::collect(&kernel, &[PathBuf::from("/usr/bin")], deadline(), &cancel),
        Err(CatalogError::UnsupportedBuiltinRoots)
    ));
    assert!(matches!(
        InstallationCatalog::collect(&kernel, &[], Instant::now(), &cancel),
        Err(CatalogError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        InstallationCatalog::collect(&kernel, &[], deadline(), &cancel),
        Err(CatalogError::Cancelled)
    ));
    assert_eq!(count.finish().unwrap(), 0);
}

#[test]
fn installation_catalog_reuses_exact_child_recipes_while_all_slots_remain_independent() {
    use std::collections::HashMap;
    use std::sync::Arc;
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    if refuses_known_writable_fixture(&kernel, &cancel) {
        return;
    }
    let catalog = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    let mut retained = HashMap::new();
    let mut visited = 0;
    for record in &catalog.slots {
        let route = record.observation.original.graph();
        for directory in &route.directories {
            visited += 1;
            let key = (
                std::ptr::from_ref(directory.original_anchor().unwrap()),
                directory
                    .canonical_path()
                    .file_name()
                    .unwrap()
                    .to_os_string(),
            );
            if let Some(previous) = retained.get(&key) {
                assert!(Arc::ptr_eq(directory, previous));
            } else {
                retained.insert(key, Arc::clone(directory));
            }
        }
        assert_eq!(
            record.observation.source().as_str(),
            record.slot.literal().unwrap().as_str()
        );
    }
    assert_eq!(catalog.slots.len(), 69);
    assert!(retained.len() < visited);
    catalog.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn installation_catalog_shares_original_system_stamps_only_within_one_attempt() {
    use std::collections::HashMap;
    use std::sync::Arc;
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    if refuses_known_writable_fixture(&kernel, &cancel) {
        return;
    }
    let first = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    let second = InstallationCatalog::collect(&kernel, &[], deadline(), &cancel).unwrap();
    let mut originals = HashMap::new();
    let mut visited = 0;
    for slot in &first.slots {
        for stamp in &slot.observation.directories {
            visited += 1;
            let key = std::ptr::from_ref(stamp.original_directory());
            if let Some(original) = originals.get(&key) {
                assert!(Arc::ptr_eq(stamp, original));
            } else {
                originals.insert(key, Arc::clone(stamp));
            }
        }
    }
    assert!(originals.len() < visited);
    for slot in &second.slots {
        for stamp in &slot.observation.directories {
            assert!(!originals.contains_key(&std::ptr::from_ref(stamp.original_directory())));
        }
    }
    assert_eq!(first.slots.len(), 69);
    assert_eq!(second.slots.len(), 69);
    first.recheck(deadline(), &cancel).unwrap();
    second.recheck(deadline(), &cancel).unwrap();
}
