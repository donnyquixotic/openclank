use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::present_path::PresentPathError;
use crate::filesystem::identity::present_path::missing::MissingPathError;
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::filesystem::identity::system_directory::SystemDirectoryError;
use crate::filesystem::identity::system_directory::SystemDirectoryMetadata;
use std::cell::Cell;
use std::collections::HashSet;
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
fn catalog_invocation_owner_retains_every_complete_slot_check_with_two_fresh_kernel_sweeps() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let invocation = measured(|control| {
        kernel
            .recheck_controlled(control)
            .map_err(|error| catalog.invocation_error(error.into()))
    });
    let mut cold = 0;
    let mut initial = 0;
    let mut tails = 0;
    let mut objects = 0;
    let mut directory_opens = 6;
    for slot in &catalog.slots {
        let owner = &slot.observation;
        cold += measured(|control| {
            kernel
                .recheck_system_path(owner, control)
                .map_err(CatalogError::from)
        });
        let mut pending: Vec<_> = owner.original.graph().native_roots().collect();
        let mut nodes = HashSet::new();
        while let Some(node) = pending.pop() {
            if nodes.insert(std::ptr::from_ref(node))
                && let Some(anchor) = node.original_anchor()
            {
                pending.push(anchor);
            }
        }
        directory_opens += 8 * u64::try_from(nodes.len()).unwrap()
            + 4 * u64::try_from(owner.directories.len()).unwrap();
        match owner.original {
            OriginalPath::Present { .. } => {
                tails += 3;
                objects += 1;
            }
            OriginalPath::Missing(_) => {
                initial += 1;
                tails += 1;
            }
        }
    }
    let expected = 2 * cold - 4 * invocation * 69 - initial - tails + 2 * invocation + objects;
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        let actual = measured(|control| catalog.recheck_controlled(control));
        assert_eq!(actual, expected);
        assert_eq!(count.finish().unwrap(), directory_opens);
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
fn catalog_invocation_owner_closes_kernel_handles_before_final_endpoint_and_missing_tails() {
    fn descriptors() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .try_fold(0, |n, entry| entry.map(|_| n + 1))
            .unwrap()
    }
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let total = measured(|control| catalog.recheck_controlled(control));
    let tails: u64 = catalog
        .slots
        .iter()
        .map(|slot| match slot.observation.original {
            OriginalPath::Present { .. } => 3,
            OriginalPath::Missing(_) => 1,
        })
        .sum();
    let last_kernel = total - tails;
    let original = descriptors();
    let count = Cell::new(0);
    let hook = || {
        count.set(count.get() + 1);
        if count.get() == last_kernel {
            assert!(descriptors() > original);
        }
        if count.get() > last_kernel {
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
    assert_eq!(descriptors(), original);
}
