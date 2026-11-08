use super::super::{InstallationCatalog, ObservedSlot, validate_with_read};
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::installation_plan;
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::fixture_metadata_enabled;
use crate::filesystem::identity::present_path::{PresentPathError, missing::MissingPathError};
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::filesystem::identity::system_directory::SystemDirectoryError;
use std::cell::Cell;
use std::fs;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn catalog(kernel: &Procfs) -> Option<InstallationCatalog<'_>> {
    let cancel = CancellationToken::new();
    if super::super::tests::refuses_known_writable_fixture(kernel, &cancel) {
        None
    } else {
        Some(InstallationCatalog::collect(kernel, &[], deadline(), &cancel).unwrap())
    }
}
fn measured(run: impl FnOnce(VerificationControl<'_>)) -> u64 {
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
fn examples<'a>(catalog: &'a InstallationCatalog<'_>) -> [&'a ObservedSlot<'a>; 3] {
    [
        catalog
            .slots
            .iter()
            .find(|slot| {
                slot.object.is_some() && slot.observation.original.graph().links.is_empty()
            })
            .unwrap(),
        catalog
            .slots
            .iter()
            .find(|slot| {
                slot.object.is_some() && !slot.observation.original.graph().links.is_empty()
            })
            .unwrap(),
        catalog
            .slots
            .iter()
            .find(|slot| slot.object.is_none())
            .unwrap(),
    ]
}
fn queries(kernel: &Procfs, slot: &SlotMetadata<'_, '_, '_>) -> u64 {
    measured(|control| {
        kernel.observe_installation_slot(slot, control).unwrap();
    })
}
#[derive(Debug, Eq, PartialEq)]
enum Stop {
    Cancelled,
    TimedOut,
}
fn stop(error: CatalogError) -> Option<Stop> {
    let path = match error {
        CatalogError::Cancelled
        | CatalogError::Native(SystemPathError::Directory(SystemDirectoryError::Cancelled)) => {
            return Some(Stop::Cancelled);
        }
        CatalogError::TimedOut
        | CatalogError::Native(SystemPathError::Directory(SystemDirectoryError::TimedOut)) => {
            return Some(Stop::TimedOut);
        }
        CatalogError::Native(
            SystemPathError::Present(path)
            | SystemPathError::Missing(MissingPathError::Native(path)),
        ) => path,
        _ => return None,
    };
    match path {
        PresentPathError::Entry(EntryError::Cancelled)
        | PresentPathError::Endpoint(KernelTargetError::Cancelled)
        | PresentPathError::Link(SymlinkMetadataError::Cancelled) => Some(Stop::Cancelled),
        PresentPathError::Entry(EntryError::TimedOut)
        | PresentPathError::Endpoint(KernelTargetError::TimedOut)
        | PresentPathError::Link(SymlinkMetadataError::TimedOut) => Some(Stop::TimedOut),
        _ => None,
    }
}

#[test]
fn slot_acquisition_keeps_both_cold_local_cuts_and_every_original_facet() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel) else {
        return;
    };
    let invocation = measured(|control| kernel.recheck_controlled(control).unwrap());
    for original in examples(&catalog) {
        let observation = &original.observation;
        let view = SlotMetadata::new(original.slot, observation);
        let count = OpenCountScope::start().unwrap();
        let cold = measured(|control| kernel.recheck_system_path(observation, control).unwrap());
        let cold_opens = count.finish_counts().unwrap();
        let native = measured(|control| {
            graph::verify_roots_controlled(observation.native_roots(), control, |checked| {
                checked.checkpoint()
            })
            .unwrap();
        });
        let facets = measured(|control| {
            graph::verify_roots_controlled(observation.native_roots(), control, |checked| {
                view.check_facets(&checked)
            })
            .unwrap();
        }) - native;
        let links = u64::try_from(observation.original.graph().links.len()).unwrap();
        let (initial, names, tail, physical, entry_lookups) = match observation.original {
            OriginalPath::Present { .. } => (0, 2 * (links + 1), 3, 1, 3 + 2 * links),
            OriginalPath::Missing(_) => (1, 2 * links, 1, 0, 2 + 4 * links),
        };
        let local = cold - 2 * invocation - native - 2 * facets - initial - names - tail;
        assert_eq!(queries(&kernel, &view), cold + local + physical);
        let old = validate_with_read(original.slot, observation, deadline(), &cancel, |path| {
            path.require_read_safe(deadline(), &cancel)
        })
        .unwrap();
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            assert_eq!(
                kernel
                    .observe_installation_slot(
                        &view,
                        VerificationControl::bounded(deadline(), &cancel)
                    )
                    .unwrap(),
                old
            );
            let opens = count.finish_counts().unwrap();
            assert_eq!(opens.directories, cold_opens.directories);
            assert_eq!(opens.entries, cold_opens.entries + entry_lookups);
        }
    }
}

#[test]
fn slot_acquisition_samples_controls_at_every_query_and_first_and_final_deadlines() {
    let kernel = Procfs::open().unwrap();
    let Some(catalog) = catalog(&kernel) else {
        return;
    };
    for original in examples(&catalog) {
        let view = SlotMetadata::new(original.slot, &original.observation);
        let total = queries(&kernel, &view);
        for at in 1..=total {
            let cancel = CancellationToken::new();
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == at {
                    cancel.cancel();
                }
            };
            let result = kernel.observe_installation_slot(
                &view,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            );
            assert_eq!(stop(result.unwrap_err()), Some(Stop::Cancelled));
            assert_eq!(n.get(), at);
        }
        for at in [1, total] {
            let cancel = CancellationToken::new();
            let end = Instant::now() + Duration::from_millis(50);
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == at {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            let result = kernel.observe_installation_slot(
                &view,
                VerificationControl::with_query_hook(end, &cancel, &hook),
            );
            assert_eq!(stop(result.unwrap_err()), Some(Stop::TimedOut));
            assert_eq!(n.get(), at);
        }
    }
}

#[test]
fn slot_acquisition_rejects_foreign_invocation_literal_and_profile_roles_before_io() {
    let kernel = Procfs::open().unwrap();
    let other = Procfs::open().unwrap();
    let Some(mut catalog) = catalog(&kernel) else {
        return;
    };
    for fault in 0..4 {
        let original = &mut catalog.slots[0];
        if fault == 2 {
            original.observation.directories.swap(0, 1);
        }
        let removed = if fault == 3 {
            original.observation.directories.pop()
        } else {
            None
        };
        let wrong = installation_plan::slots()
            .find(|slot| *slot != original.slot)
            .unwrap();
        let view = SlotMetadata::new(
            if fault == 1 { wrong } else { original.slot },
            &original.observation,
        );
        let count = OpenCountScope::start().unwrap();
        let result = (if fault == 0 { &other } else { &kernel })
            .observe_installation_slot(&view, VerificationControl::unbounded());
        let expected = if fault < 2 {
            CatalogError::Changed
        } else {
            CatalogError::Native(SystemPathError::Directory(SystemDirectoryError::Changed))
        };
        assert_eq!(result, Err(expected));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        if fault == 2 {
            original.observation.directories.swap(0, 1);
        }
        if let Some(removed) = removed {
            original.observation.directories.push(removed);
        }
    }
}

#[test]
fn slot_acquisition_retains_original_read_and_deny_only_mode_decisions() {
    let kernel = Procfs::open().unwrap();
    let Some(mut catalog) = catalog(&kernel) else {
        return;
    };
    for class in [MetadataClass::Read, MetadataClass::DenyOnly] {
        let original = catalog
            .slots
            .iter_mut()
            .find(|slot| slot.object.is_some() && slot.slot.program().metadata_class() == class)
            .unwrap();
        let OriginalPath::Present { mode, .. } = &mut original.observation.original else {
            unreachable!()
        };
        *mode |= 0o4000;
        let view = SlotMetadata::new(original.slot, &original.observation);
        let expected = if class == MetadataClass::Read {
            SystemPathError::SetIdRead
        } else {
            SystemPathError::Changed
        };
        assert_eq!(
            kernel.observe_installation_slot(&view, VerificationControl::unbounded()),
            Err(CatalogError::Native(expected))
        );
    }
}

#[test]
fn slot_acquisition_closes_transient_handles_before_all_final_tails() {
    fn descriptors() -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .try_fold(0, |count, entry| entry.map(|_| count + 1))
            .unwrap()
    }
    let kernel = Procfs::open().unwrap();
    let Some(catalog) = catalog(&kernel) else {
        return;
    };
    let invocation = measured(|control| kernel.recheck_controlled(control).unwrap());
    for original in examples(&catalog) {
        let view = SlotMetadata::new(original.slot, &original.observation);
        let total = queries(&kernel, &view);
        let links = u64::try_from(original.observation.original.graph().links.len()).unwrap();
        let (names, tail) = match original.observation.original {
            OriginalPath::Present { .. } => (2 * (links + 1), 3),
            OriginalPath::Missing(_) => (2 * links, 1),
        };
        let last_kernel = total - tail;
        let last_native = last_kernel - invocation - names;
        let baseline = descriptors();
        let cancel = CancellationToken::new();
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            let q = n.get();
            if q == last_kernel || (q == last_native && !fixture_metadata_enabled()) {
                assert!(descriptors() > baseline);
            }
            if q == last_native && fixture_metadata_enabled() {
                assert_eq!(descriptors(), baseline);
            }
            if (last_native + 1..=last_native + names).contains(&q) || q > last_kernel {
                assert_eq!(descriptors(), baseline);
            }
        };
        kernel
            .observe_installation_slot(
                &view,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
        assert_eq!(n.get(), total);
        assert_eq!(descriptors(), baseline);
    }
}
