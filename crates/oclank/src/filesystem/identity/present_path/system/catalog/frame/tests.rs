use super::*;
use crate::filesystem::identity::native::fixture_metadata_enabled;
use crate::filesystem::identity::symlink::SymlinkMetadata;

mod counts;
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::present_path::PresentPathError;
use crate::filesystem::identity::present_path::missing::MissingPathError;
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::filesystem::identity::system_directory::SystemDirectoryError;
use crate::filesystem::identity::system_directory::SystemDirectoryMetadata;
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}
fn catalog<'kernel>(
    kernel: &'kernel Procfs,
    cancel: &CancellationToken,
) -> Option<InstallationCatalog<'kernel>> {
    if super::super::tests::refuses_known_writable_fixture(kernel, cancel) {
        None
    } else {
        Some(InstallationCatalog::collect(kernel, &[], deadline(), cancel).unwrap())
    }
}
fn measured(run: impl FnOnce(VerificationControl<'_>) -> Result<(), CatalogError>) -> u64 {
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let hook = || count.set(count.get() + 1);
    run(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &hook,
    ))
    .unwrap();
    count.get()
}

fn queries(catalog: &InstallationCatalog<'_>) -> u64 {
    measured(|control| catalog.recheck_controlled(control))
}

fn stopped(error: CatalogError, expired: bool) -> bool {
    let path = match error {
        CatalogError::Cancelled => return !expired,
        CatalogError::TimedOut => return expired,
        CatalogError::Native(SystemPathError::Directory(error)) => {
            return error
                == if expired {
                    SystemDirectoryError::TimedOut
                } else {
                    SystemDirectoryError::Cancelled
                };
        }
        CatalogError::Native(
            SystemPathError::Present(error)
            | SystemPathError::Missing(MissingPathError::Native(error)),
        ) => error,
        _ => return false,
    };
    if expired {
        matches!(
            path,
            PresentPathError::Entry(super::super::EntryError::TimedOut)
                | PresentPathError::Endpoint(KernelTargetError::TimedOut)
                | PresentPathError::Link(SymlinkMetadataError::TimedOut)
        )
    } else {
        matches!(
            path,
            PresentPathError::Entry(super::super::EntryError::Cancelled)
                | PresentPathError::Endpoint(KernelTargetError::Cancelled)
                | PresentPathError::Link(SymlinkMetadataError::Cancelled)
        )
    }
}

#[test]
fn catalog_invocation_owner_keeps_actual_controls_through_first_and_final_queries() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let total = measured(|control| catalog.recheck_controlled(control));
    for stop in (0..=69).map(|part| 1 + (total - 1) * part / 69) {
        let cancel = CancellationToken::new();
        let count = Cell::new(0);
        let hook = || {
            count.set(count.get() + 1);
            if count.get() == stop {
                cancel.cancel();
            }
        };
        let error = catalog
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &hook,
            ))
            .unwrap_err();
        assert!(stopped(error, false), "{error:?}");
        assert_eq!(count.get(), stop);
    }
    for stop in [1, total] {
        let count = Cell::new(0);
        let end = Instant::now() + Duration::from_secs(1);
        let hook = || {
            count.set(count.get() + 1);
            if count.get() == stop {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
        };
        let error = catalog
            .recheck_controlled(VerificationControl::with_query_hook(end, &cancel, &hook))
            .unwrap_err();
        assert!(stopped(error, true), "{error:?}");
        assert_eq!(count.get(), stop);
    }
}

#[test]
fn catalog_invocation_owner_refuses_foreign_context_and_roles_before_native_io() {
    let kernel = Procfs::open().unwrap();
    let foreign = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for fault in 0..3 {
        let Some(mut catalog) = catalog(&kernel, &cancel) else {
            return;
        };
        match fault {
            0 => {
                catalog.slots[68].observation = super::super::SystemPathMetadata::open(
                    catalog.slots[68].slot.literal().unwrap(),
                    &foreign,
                    deadline(),
                    &cancel,
                )
                .unwrap();
            }
            1 => catalog.slots[68].slot = catalog.slots[0].slot,
            2 => {
                catalog.slots[68].observation.directories[0] = Arc::new(
                    SystemDirectoryMetadata::observe(
                        NativeDirectory::open(Path::new("/")).unwrap(),
                        deadline(),
                        &cancel,
                    )
                    .unwrap(),
                );
            }
            _ => unreachable!(),
        }
        let count = Cell::new(0);
        let hook = || count.set(count.get() + 1);
        assert!(
            catalog
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &cancel,
                    &hook
                ))
                .is_err()
        );
        assert_eq!(count.get(), 0);
    }
}

#[test]
fn catalog_invocation_owner_preserves_read_and_deny_only_set_id_decisions() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(mut catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    for class in [MetadataClass::Read, MetadataClass::DenyOnly] {
        let index = catalog
            .slots
            .iter()
            .position(|slot| {
                slot.slot.program().metadata_class() == class
                    && matches!(slot.observation.original, OriginalPath::Present { .. })
            })
            .unwrap();
        let slot = &mut catalog.slots[index];
        let OriginalPath::Present { mode, .. } = &mut slot.observation.original else {
            unreachable!()
        };
        let original = *mode;
        *mode |= 0o6000;
        let expected = if class == MetadataClass::Read {
            Err(CatalogError::Native(SystemPathError::SetIdRead))
        } else {
            Ok(())
        };
        assert_eq!(slot.require_read_mode(), expected);
        if class == MetadataClass::Read {
            assert_eq!(catalog.recheck(deadline(), &cancel), expected);
        }
        let OriginalPath::Present { mode, .. } = &mut catalog.slots[index].observation.original
        else {
            unreachable!()
        };
        *mode = original;
    }
}

#[test]
fn catalog_owner_closes_transient_native_and_invocation_handles_before_all_final_tails() {
    fn descriptors() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .try_fold(0, |count, entry| entry.map(|_| count + 1))
            .unwrap()
    }
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let total = queries(&catalog);
    let (native_queries, profile_queries) = counts::union_query_counts(&catalog);
    let (held_names, tails) = catalog.slots.iter().fold((0, 0), |(held, tail), slot| {
        let links = u64::try_from(slot.observation.original.graph().links.len()).unwrap();
        match slot.observation.original {
            OriginalPath::Present { .. } => (held + 2 * (links + 1), tail + 3),
            OriginalPath::Missing(_) => (held + 2 * links, tail + 1),
        }
    });
    let last_kernel = total - tails;
    let last_native = last_kernel - 27 - held_names;
    let profile_end = last_native - native_queries / 2;
    let profile_start = profile_end - profile_queries + 1;
    let original_directories = directory_descriptors();
    let closing_profile_seen = Cell::new(false);
    let original = descriptors();
    let count = Cell::new(0);
    let hook = || {
        count.set(count.get() + 1);
        let query = count.get();
        if (profile_start..=profile_end).contains(&query)
            && directory_descriptors() > original_directories
        {
            closing_profile_seen.set(true);
        }
        if query == last_kernel || (query == last_native && !fixture_metadata_enabled()) {
            assert!(descriptors() > original);
        }
        if query == last_native && fixture_metadata_enabled() {
            assert_eq!(descriptors(), original);
        }
        if (last_native + 1..=last_native + held_names).contains(&query) || query > last_kernel {
            assert_eq!(descriptors(), original);
        }
    };
    catalog
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ))
        .unwrap();
    assert_eq!(count.get(), total);
    assert!(closing_profile_seen.get());
    assert_eq!(descriptors(), original);
}

fn directory_descriptors() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| match std::fs::metadata(entry.unwrap().path()) {
            Ok(metadata) => Some(metadata.is_dir()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("descriptor fixture metadata failed: {error}"),
        })
        .filter(|directory| *directory)
        .count()
}

#[test]
fn catalog_owner_keeps_the_last_slot_physical_identity_obligation() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(mut catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    catalog.slots[68].object = Some(ObjectId {
        device: 0,
        inode: 0,
    });
    assert_eq!(
        catalog.recheck(deadline(), &cancel),
        Err(CatalogError::Changed)
    );
}

#[test]
fn catalog_owner_checks_original_alias_metadata_even_when_endpoint_and_uid_are_unchanged() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(mut catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let fd = rustix::fs::open(
        c"/proc/self",
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let foreign = SymlinkMetadata::observe(&fd, deadline(), &cancel).unwrap();
    assert_eq!(foreign.owner_uid(), 0);
    let slot = catalog
        .slots
        .iter_mut()
        .find(|slot| slot.observation.source().as_str() == "/bin/git")
        .unwrap();
    let OriginalPath::Present { path, .. } = &mut slot.observation.original else {
        panic!("Git fixture missing")
    };
    assert_ne!(path.graph.links[0].metadata.target(), foreign.target());
    path.graph.links[0].metadata = foreign;
    assert!(matches!(
        catalog.recheck(deadline(), &cancel),
        Err(CatalogError::Native(SystemPathError::Present(
            PresentPathError::Link(SymlinkMetadataError::Changed)
        )))
    ));
}
