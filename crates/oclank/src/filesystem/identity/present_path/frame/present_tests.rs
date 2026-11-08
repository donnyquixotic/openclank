use super::tests::{alias_fixture, deadline, inventory, literal, program};
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::executable::ExecutableMetadataError;
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::procfs::{Procfs, descriptor_name::DescriptorNameError};
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn queries(path: &PresentPath<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let queried = Cell::new(0);
    let hook = || queried.set(queried.get() + 1);
    path.graph
        .kernel
        .recheck_present_path(
            path,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    queried.get()
}

fn native_queries(path: &PresentPath<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let queried = Cell::new(0);
    let hook = || queried.set(queried.get() + 1);
    graph::verify_roots_controlled(
        path.graph
            .native_roots()
            .chain([path.final_entry.native_parent()]),
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    assert_eq!(queried.get() % 2, 0);
    queried.get()
}

#[test]
fn present_owner_counts_complete_fresh_checks_through_deep_original_graphs() {
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("present-owner-depth");
        let mut path = scratch.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        path.push("program");
        program(&path);
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        let (nodes, edges, route_subjects) = inventory(&owner.graph);
        let subjects = route_subjects + 2;
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.recheck(deadline(), &cancel).unwrap();
            let opens = count.finish().unwrap();
            assert_eq!(
                opens,
                2 * u64::try_from(fixture_local_opens()).unwrap() * nodes + 6
            );
            assert!(opens <= 8 * (nodes + edges + subjects) + 32);
        }
    }
}

#[test]
fn present_owner_checks_all_aliases_and_endpoints_in_one_original_scope() {
    let mut previous = None;
    for links in [1, 4, 8, 16, 20] {
        let scratch = Scratch::created("present-owner-aliases");
        let path = alias_fixture(&scratch, links);
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        let actual = queries(&owner);
        assert_eq!(
            actual,
            native_queries(&owner) + 88 + 15 * u64::try_from(links).unwrap()
        );
        if let Some((prior_links, prior_queries)) = previous {
            assert_eq!(
                actual - prior_queries,
                15 * u64::try_from(links - prior_links).unwrap()
            );
        }
        previous = Some((links, actual));
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.recheck(deadline(), &cancel).unwrap();
            assert_eq!(
                count.finish().unwrap(),
                6 * u64::try_from(fixture_local_opens()).unwrap() + 6
            );
        }
    }
}

#[test]
fn present_owner_stops_after_every_actual_query_without_releasing_a_path_proof() {
    let scratch = Scratch::created("present-owner-cancel");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let owner = PresentPath::open(
        literal(&path),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    for stop in 1..=queries(&owner) {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                cancel.cancel();
            }
        };
        let result = kernel.recheck_present_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        );
        assert!(matches!(
            result,
            Err(PresentPathError::Entry(EntryError::Cancelled)
                | PresentPathError::Endpoint(KernelTargetError::Cancelled)
                | PresentPathError::Link(SymlinkMetadataError::Cancelled))
        ));
        assert_eq!(queried.get(), stop);
    }
}

#[test]
fn present_owner_final_entry_name_follows_native_closing_before_kernel_closing() {
    let scratch = Scratch::created("present-owner-final-name");
    fs::create_dir(scratch.join("dir")).unwrap();
    let path = scratch.join("dir/program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let last_native = queries(&owner) - 2 - 27 - 3;
    let queried = Cell::new(0);
    let hook = || {
        queried.set(queried.get() + 1);
        if queried.get() == last_native {
            fs::rename(scratch.join("dir"), scratch.join("moved")).unwrap();
        }
    };
    assert!(matches!(
        kernel.recheck_present_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    assert_eq!(queried.get(), last_native + 2);
}

#[test]
fn present_owner_final_endpoint_metadata_follows_invocation_closing() {
    let scratch = Scratch::created("present-owner-final-metadata");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let total = queries(&owner);
    let queried = Cell::new(0);
    let hook = || {
        queried.set(queried.get() + 1);
        if queried.get() == total - 3 {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o711)).unwrap();
        }
    };
    assert!(matches!(
        kernel.recheck_present_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Endpoint(KernelTargetError::Metadata(
            ExecutableMetadataError::Changed
        )))
    ));
    assert_eq!(queried.get(), total);
}

#[test]
fn present_owner_requires_exact_original_invocation_before_native_io() {
    let scratch = Scratch::created("present-owner-invocation");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let owner = PresentPath::open(
        literal(&path),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    let other = Procfs::open().unwrap();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        other.recheck_present_path(&owner, VerificationControl::unbounded()),
        Err(PresentPathError::Entry(EntryError::Kernel(
            DescriptorNameError::Changed
        )))
    ));
    assert_eq!(count.finish().unwrap(), 3);
}

#[test]
fn present_owner_preserves_actual_whole_lookup_failure_before_simultaneous_cancel() {
    let scratch = Scratch::created("present-owner-native-error");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let lookup = 27 + native_queries(&owner) / 2 + 5;
    let queried = Cell::new(0);
    let hook = || {
        queried.set(queried.get() + 1);
        if queried.get() == lookup - 1 {
            fs::remove_file(&path).unwrap();
        }
        if queried.get() == lookup {
            cancel.cancel();
        }
    };
    assert!(matches!(
        kernel.recheck_present_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Endpoint(KernelTargetError::Changed))
    ));
    assert!(cancel.is_cancelled());
    assert_eq!(queried.get(), lookup);
}

#[test]
fn present_owner_checks_original_deadline_at_first_and_final_queries() {
    let scratch = Scratch::created("present-owner-expiry");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    for stop in [1, queries(&owner)] {
        let deadline = Instant::now() + Duration::from_millis(100);
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            kernel.recheck_present_path(
                &owner,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(PresentPathError::Endpoint(KernelTargetError::TimedOut))
        ));
        assert_eq!(queried.get(), stop);
    }
}

#[test]
fn present_owner_requires_final_entry_to_match_the_captured_opaque_endpoint() {
    let scratch = Scratch::created("present-owner-endpoint-role");
    let path = scratch.join("program");
    let other = scratch.join("other");
    program(&path);
    program(&other);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    owner.endpoint = crate::filesystem::identity::kernel_target::KernelTarget::open(
        &other,
        &kernel,
        deadline(),
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        owner.recheck(deadline(), &cancel),
        Err(PresentPathError::Endpoint(KernelTargetError::Changed))
    ));
}
