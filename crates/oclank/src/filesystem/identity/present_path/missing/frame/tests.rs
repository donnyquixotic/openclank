use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::procfs::{Procfs, descriptor_name::DescriptorNameError};
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::fixture::Scratch;
use oclank_core::permissions::LiteralCommandSelector;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}
fn fixture(scratch: &Scratch, links: usize) -> std::path::PathBuf {
    fs::create_dir(scratch.join("dir")).unwrap();
    for i in 0..links {
        let target = if i + 1 == links {
            "dir".to_owned()
        } else {
            format!("l{}", i + 1)
        };
        symlink(target, scratch.join(format!("l{i}"))).unwrap();
    }
    scratch.join("l0/missing/child")
}
fn queries(path: &MissingPath<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    path.kernel
        .recheck_missing_path(
            path,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    n.get()
}
fn native_queries(path: &MissingPath<'_, '_>) -> u64 {
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    graph::verify_roots_controlled(
        path.graph.native_roots(),
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    assert_eq!(n.get() % 2, 0);
    n.get()
}
fn nodes(path: &MissingPath<'_, '_>) -> u64 {
    let mut pending: Vec<_> = path.graph.native_roots().collect();
    let mut found = HashSet::new();
    while let Some(node) = pending.pop() {
        if found.insert(std::ptr::from_ref(node))
            && let Some(parent) = node.original_anchor()
        {
            pending.push(parent);
        }
    }
    u64::try_from(found.len()).unwrap()
}

#[test]
fn missing_owner_counts_complete_fresh_checks_through_deep_original_graphs() {
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("missing-owner-depth");
        let mut path = scratch.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        path.push("missing/child");
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        let count_nodes = nodes(&owner);
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.recheck(deadline(), &cancel).unwrap();
            let opens = count.finish().unwrap();
            assert_eq!(
                opens,
                2 * u64::try_from(fixture_local_opens()).unwrap() * count_nodes + 6
            );
            assert!(opens <= 8 * count_nodes + 32);
        }
        assert_eq!(queries(&owner), native_queries(&owner) + 58);
        assert_eq!(owner.missing_name(), "missing");
        assert_eq!(owner.unresolved_suffix(), "child");
    }
}

#[test]
fn missing_owner_keeps_all_alias_and_absence_queries_in_one_original_scope() {
    let mut previous_nodes = None;
    for links in [1, 4, 8, 16, 20] {
        let scratch = Scratch::created("missing-owner-aliases");
        let path = fixture(&scratch, links);
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        assert_eq!(owner.graph.links.len(), links);
        assert_eq!(
            queries(&owner),
            native_queries(&owner) + 58 + 28 * u64::try_from(links).unwrap()
        );
        let count_nodes = nodes(&owner);
        if let Some(previous) = previous_nodes {
            assert_eq!(count_nodes, previous);
        }
        previous_nodes = Some(count_nodes);
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.recheck(deadline(), &cancel).unwrap();
            assert_eq!(
                count.finish().unwrap(),
                2 * u64::try_from(fixture_local_opens()).unwrap() * count_nodes + 6
            );
        }
    }
}

#[test]
fn missing_owner_stops_after_every_actual_query_including_both_absence_results() {
    let scratch = Scratch::created("missing-owner-cancel");
    let path = fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let owner = MissingPath::open(
        literal(&path),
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
        assert!(matches!(
            kernel.recheck_missing_path(
                &owner,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(MissingPathError::Native(
                PresentPathError::Entry(EntryError::Cancelled)
                    | PresentPathError::Endpoint(KernelTargetError::Cancelled)
                    | PresentPathError::Link(SymlinkMetadataError::Cancelled)
            ))
        ));
        assert_eq!(n.get(), stop);
    }
}

#[test]
fn missing_owner_second_query_rejects_created_component_while_whole_input_stays_missing() {
    for kind in ["directory", "dangling"] {
        let scratch = Scratch::created("missing-owner-between-queries");
        let path = fixture(&scratch, 1);
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        let first = 1 + 27 + native_queries(&owner) / 2 + 13 + 1;
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            if n.get() == first {
                if kind == "directory" {
                    fs::create_dir(scratch.join("dir/missing")).unwrap();
                } else {
                    symlink("unknown", scratch.join("dir/missing")).unwrap();
                }
            }
        };
        assert_eq!(
            kernel.recheck_missing_path(
                &owner,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(MissingPathError::Native(PresentPathError::Entry(
                EntryError::Changed
            )))
        );
        assert_eq!(n.get(), first + 1);
        owner
            .require_missing_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap();
    }
}

#[test]
fn missing_owner_final_whole_lookup_preserves_actual_loop_error_before_cancel() {
    let scratch = Scratch::created("missing-owner-whole-lookup");
    let path = fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let total = queries(&owner);
    let n = Cell::new(0);
    let hook = || {
        n.set(n.get() + 1);
        if n.get() == total - 1 {
            fs::remove_file(scratch.join("l0")).unwrap();
            symlink("l0", scratch.join("l0")).unwrap();
        }
        if n.get() == total {
            cancel.cancel();
        }
    };
    assert_eq!(
        kernel.recheck_missing_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(MissingPathError::Native(PresentPathError::Endpoint(
            KernelTargetError::Lookup(std::io::Error::from(rustix::io::Errno::LOOP).kind())
        )))
    );
    assert!(cancel.is_cancelled());
    assert_eq!(n.get(), total);
}

#[test]
fn missing_owner_requires_exact_invocation_before_native_graph_io() {
    let scratch = Scratch::created("missing-owner-invocation");
    let path = fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let owner = MissingPath::open(
        literal(&path),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    let other = Procfs::open().unwrap();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        other.recheck_missing_path(&owner, VerificationControl::unbounded()),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Kernel(DescriptorNameError::Changed)
        )))
    );
    assert_eq!(count.finish().unwrap(), 3);
}

#[test]
fn missing_owner_requires_the_absence_parent_to_be_the_original_route_endpoint() {
    let scratch = Scratch::created("missing-owner-parent-role");
    let path = fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    owner.missing = owner
        .graph
        .root
        .select_missing_entry(OsStr::new("separate-missing"), deadline(), &cancel)
        .unwrap();
    assert_eq!(
        owner.recheck(deadline(), &cancel),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Changed
        )))
    );
}

#[test]
fn missing_owner_checks_original_deadline_at_first_and_final_native_queries() {
    let scratch = Scratch::created("missing-owner-expiry");
    let path = fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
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
            kernel.recheck_missing_path(
                &owner,
                VerificationControl::with_query_hook(end, &cancel, &hook)
            ),
            Err(MissingPathError::Native(PresentPathError::Entry(
                EntryError::TimedOut
            )))
        );
        assert_eq!(n.get(), stop);
    }
}

#[test]
fn missing_owner_final_held_alias_name_follows_native_closing() {
    let scratch = Scratch::created("missing-owner-late-alias-name");
    fs::create_dir(scratch.join("branch")).unwrap();
    fs::create_dir(scratch.join("dir")).unwrap();
    symlink("../dir", scratch.join("branch/link")).unwrap();
    let path = scratch.join("branch/link/missing/child");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let last_native = queries(&owner) - 2 - 27 - 1;
    let n = Cell::new(0);
    let hook = || {
        n.set(n.get() + 1);
        if n.get() == last_native {
            fs::rename(scratch.join("branch"), scratch.join("moved")).unwrap();
        }
    };
    assert_eq!(
        kernel.recheck_missing_path(
            &owner,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Changed
        )))
    );
    assert_eq!(n.get(), last_native + 2);
}

#[test]
fn missing_owner_unexpected_present_target_keeps_native_metadata_failure() {
    use crate::filesystem::identity::executable::ExecutableMetadataError;
    let scratch = Scratch::created("missing-owner-present-metadata");
    let path = scratch.join("absent");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(
        owner.recheck(deadline(), &cancel),
        Err(MissingPathError::Native(PresentPathError::Endpoint(
            KernelTargetError::Metadata(ExecutableMetadataError::WrongKind)
        )))
    );
}
