use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::native::fixture_metadata_enabled;
use crate::filesystem::identity::procfs::Procfs;
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::filesystem::identity::system_directory::SystemDirectoryMetadata;
use crate::fixture::Scratch;
use oclank_core::permissions::LiteralCommandSelector;
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}
fn sources() -> [PathBuf; 3] {
    let unique = Scratch::named("system-owner-missing");
    [
        PathBuf::from("/usr/bin/git"),
        PathBuf::from("/bin/git"),
        Path::new("/usr/bin")
            .join(unique.file_name().unwrap())
            .join("child"),
    ]
}
fn queries(owner: &SystemPathMetadata<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    owner
        .original
        .graph()
        .kernel
        .recheck_system_path(
            owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    n.get()
}
fn native_queries(owner: &SystemPathMetadata<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    graph::verify_roots_controlled(
        owner.original.graph().native_roots(),
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    n.get()
}
fn inventory(owner: &SystemPathMetadata<'_, '_>) -> (u64, u64, u64, u64) {
    let route = owner.original.graph();
    let mut pending: Vec<_> = route.native_roots().collect();
    let mut found = HashSet::new();
    let mut edges = 0;
    while let Some(node) = pending.pop() {
        if found.insert(std::ptr::from_ref(node))
            && let Some(parent) = node.original_anchor()
        {
            edges += 1;
            pending.push(parent);
        }
    }
    let links = u64::try_from(route.links.len()).unwrap();
    let subjects = match owner.original {
        OriginalPath::Present { .. } => 5,
        OriginalPath::Missing(_) => 4,
    } + links;
    (
        u64::try_from(found.len()).unwrap(),
        edges,
        u64::try_from(owner.directories.len()).unwrap(),
        subjects,
    )
}
fn cancelled(error: SystemPathError) -> bool {
    let path = match error {
        SystemPathError::Directory(error) => return error == SystemDirectoryError::Cancelled,
        SystemPathError::Present(error)
        | SystemPathError::Missing(MissingPathError::Native(error)) => error,
        _ => return false,
    };
    matches!(
        path,
        PresentPathError::Entry(EntryError::Cancelled)
            | PresentPathError::Endpoint(KernelTargetError::Cancelled)
            | PresentPathError::Link(SymlinkMetadataError::Cancelled)
    )
}

#[test]
fn system_owner_counts_complete_fresh_present_missing_and_alias_profile_scopes() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in sources() {
        let owner =
            SystemPathMetadata::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
        let (nodes, edges, profiles, subjects) = inventory(&owner);
        let links = u64::try_from(owner.original.graph().links.len()).unwrap();
        let local = match owner.original {
            OriginalPath::Present { .. } => 90 + 15 * links,
            OriginalPath::Missing(_) => 58 + 28 * links,
        };
        assert_eq!(
            queries(&owner),
            native_queries(&owner) + 20 * profiles + local
        );
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.recheck(deadline(), &cancel).unwrap();
            let opens = count.finish().unwrap();
            assert_eq!(
                opens,
                2 * u64::try_from(fixture_local_opens()).unwrap() * nodes + 2 * profiles + 6
            );
            assert!(opens <= 8 * (nodes + edges + profiles + subjects) + 32);
        }
    }
}

#[test]
fn system_owner_stops_at_every_native_path_profile_and_closing_query() {
    let kernel = Procfs::open().unwrap();
    for source in sources() {
        let owner = SystemPathMetadata::open(
            literal(&source),
            &kernel,
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap();
        for stop in 1..=queries(&owner) {
            let cancel = CancellationToken::new();
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    cancel.cancel();
                }
            };
            let result = kernel.recheck_system_path(
                &owner,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            );
            assert!(cancelled(result.unwrap_err()));
            assert_eq!(n.get(), stop);
        }
    }
}

#[test]
fn system_owner_requires_the_exact_original_invocation_before_directory_io() {
    let kernel = Procfs::open().unwrap();
    let other = Procfs::open().unwrap();
    for source in sources() {
        let owner = SystemPathMetadata::open(
            literal(&source),
            &kernel,
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap();
        let count = OpenCountScope::start().unwrap();
        assert_eq!(
            other.recheck_system_path(&owner, VerificationControl::unbounded()),
            Err(owner
                .original
                .path_error(EntryError::Kernel(DescriptorNameError::Changed).into()))
        );
        assert_eq!(count.finish().unwrap(), 3);
    }
}

#[test]
fn system_owner_requires_every_captured_system_stamp_at_its_original_route_role() {
    use std::sync::Arc;
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in sources() {
        for fault in 0..3 {
            let mut owner =
                SystemPathMetadata::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
            match fault {
                0 => {
                    let fresh = NativeDirectory::open(
                        owner.directories[0].original_directory().canonical_path(),
                    )
                    .unwrap();
                    owner.directories[0] = Arc::new(
                        SystemDirectoryMetadata::observe(fresh, deadline(), &cancel).unwrap(),
                    );
                }
                1 => {
                    let different = Arc::clone(&owner.original.graph().directories[0]);
                    owner.directories[0] = Arc::new(
                        SystemDirectoryMetadata::observe(different, deadline(), &cancel).unwrap(),
                    );
                }
                2 => {
                    owner.directories.pop().unwrap();
                }
                _ => unreachable!(),
            }
            let count = OpenCountScope::start().unwrap();
            assert_eq!(
                owner.recheck(deadline(), &cancel),
                Err(SystemPathError::Directory(SystemDirectoryError::Changed))
            );
            assert_eq!(count.finish().unwrap(), 3);
        }
    }
}

#[test]
fn system_owner_keeps_original_deadlines_through_first_and_final_queries() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in sources() {
        let owner =
            SystemPathMetadata::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
        let expected = match owner.original {
            OriginalPath::Present { .. } => {
                SystemPathError::Present(PresentPathError::Endpoint(KernelTargetError::TimedOut))
            }
            OriginalPath::Missing(_) => SystemPathError::Missing(MissingPathError::Native(
                PresentPathError::Entry(EntryError::TimedOut),
            )),
        };
        for stop in [1, queries(&owner)] {
            let end = Instant::now() + Duration::from_millis(100);
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            assert_eq!(
                kernel.recheck_system_path(
                    &owner,
                    VerificationControl::with_query_hook(end, &cancel, &hook)
                ),
                Err(expected)
            );
            assert_eq!(n.get(), stop);
        }
    }
}

#[test]
fn system_owner_final_tails_follow_transient_directory_and_invocation_handle_closing() {
    use std::fs;
    fn descriptors() -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .try_fold(0, |count, entry| entry.map(|_| count + 1))
            .unwrap()
    }
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in sources() {
        let owner =
            SystemPathMetadata::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
        let total = queries(&owner);
        let links = u64::try_from(owner.original.graph().links.len()).unwrap();
        let (held_names, endpoint_tail) = match owner.original {
            OriginalPath::Present { .. } => (2 * (links + 1), 3),
            OriginalPath::Missing(_) => (2 * links, 1),
        };
        let last_kernel = total - endpoint_tail;
        let last_native = last_kernel - 27 - held_names;
        let original = descriptors();
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            let query = n.get();
            if query == last_kernel || (query == last_native && !fixture_metadata_enabled()) {
                assert!(descriptors() > original);
            }
            if query == last_native && fixture_metadata_enabled() {
                assert_eq!(descriptors(), original);
            }
            if (last_native + 1..=last_native + held_names).contains(&query) || query > last_kernel
            {
                assert_eq!(descriptors(), original);
            }
        };
        kernel
            .recheck_system_path(
                &owner,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
        assert_eq!(n.get(), total);
        assert_eq!(descriptors(), original);
    }
}
