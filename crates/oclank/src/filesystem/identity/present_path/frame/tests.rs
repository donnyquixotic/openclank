use super::super::NativeComponent;
use super::super::PresentPath;
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::procfs::{Procfs, descriptor_name::DescriptorNameError};
use crate::fixture::Scratch;
use oclank_core::permissions::LiteralCommandSelector;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

pub(super) fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}

pub(super) fn program(path: &Path) {
    fs::write(path, b"unread executable fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
}

pub(super) fn inventory(route: &Collector<'_>) -> (u64, u64, u64) {
    let mut pending: Vec<_> = [route.root.as_ref(), route.current.as_ref()]
        .into_iter()
        .chain(route.directories.iter().map(AsRef::as_ref))
        .chain(route.links.iter().map(|link| link.entry.native_parent()))
        .collect();
    let mut nodes = HashSet::new();
    let mut edges = 0;
    while let Some(directory) = pending.pop() {
        if nodes.insert(std::ptr::from_ref(directory))
            && let Some(anchor) = directory.original_anchor()
        {
            edges += 1;
            pending.push(anchor);
        }
    }
    (
        u64::try_from(nodes.len()).unwrap(),
        edges,
        3 + u64::try_from(route.links.len()).unwrap(),
    )
}

pub(super) fn alias_fixture(scratch: &Scratch, links: usize) -> std::path::PathBuf {
    program(&scratch.join("program"));
    for index in 0..links {
        let target = if index + 1 == links {
            "program".to_owned()
        } else {
            format!("l{}", index + 1)
        };
        symlink(target, scratch.join(format!("l{index}"))).unwrap();
    }
    scratch.join("l0")
}

fn queries(route: &Collector<'_>) -> u64 {
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    route
        .kernel
        .recheck_collector_controlled(
            route,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    queries.get()
}

#[test]
fn collector_complete_frame_counts_all_original_directory_and_kernel_sweeps_at_depth() {
    for depth in [4, 8, 16, 32] {
        let scratch = Scratch::created("collector-owner-depth");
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
        let (nodes, edges, subjects) = inventory(&owner.graph);
        assert!(nodes >= depth);
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.graph.recheck(deadline(), &cancel).unwrap();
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
fn collector_complete_frame_counts_every_alias_without_repeating_directory_guards() {
    let mut previous = None;
    for links in [1, 4, 8, 16, 20] {
        let scratch = Scratch::created("collector-owner-links");
        let path = alias_fixture(&scratch, links);
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        assert_eq!(owner.graph.links.len(), links);
        let (nodes, edges, subjects) = inventory(&owner.graph);
        assert_eq!(nodes, 3);
        let actual_queries = queries(&owner.graph);
        if let Some((prior_links, prior_queries)) = previous {
            assert_eq!(
                actual_queries - prior_queries,
                15 * u64::try_from(links - prior_links).unwrap()
            );
        }
        previous = Some((links, actual_queries));
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            owner.graph.recheck(deadline(), &cancel).unwrap();
            assert_eq!(
                count.finish().unwrap(),
                6 * u64::try_from(fixture_local_opens()).unwrap() + 6
            );
            assert!(18 <= 8 * (nodes + edges + subjects) + 32);
        }
    }
}

#[test]
fn collector_complete_frame_checks_every_query_including_all_link_byte_queries() {
    let scratch = Scratch::created("collector-owner-cancel");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let owner = PresentPath::open(
        literal(&path),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    let total = queries(&owner.graph);
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                cancel.cancel();
            }
        };
        let result = kernel.recheck_collector_controlled(
            &owner.graph,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        );
        assert!(matches!(
            result,
            Err(PresentPathError::Entry(EntryError::Cancelled)
                | PresentPathError::Link(
                    crate::filesystem::identity::symlink::SymlinkMetadataError::Cancelled
                ))
        ));
        assert_eq!(queried.get(), stop);
    }
}

#[test]
fn collector_complete_frame_keeps_final_held_link_check_after_native_closing() {
    let scratch = Scratch::created("collector-owner-final-link");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    let last_native = queries(&owner.graph) - 2 - 27;
    let queried = Cell::new(0);
    let hook = || {
        queried.set(queried.get() + 1);
        if queried.get() == last_native {
            fs::remove_file(&path).unwrap();
            symlink("program", &path).unwrap();
        }
    };
    assert!(matches!(
        kernel.recheck_collector_controlled(
            &owner.graph,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    assert_eq!(queried.get(), last_native + 1);
    assert!(owner.graph.recheck(deadline(), &cancel).is_err());
}

#[test]
fn collector_complete_frame_rechecks_departed_original_directory_after_parent_steps() {
    let scratch = Scratch::created("collector-owner-departed");
    fs::create_dir(scratch.join("old")).unwrap();
    fs::create_dir(scratch.join("new")).unwrap();
    program(&scratch.join("new/program"));
    symlink("old/../new/program", scratch.join("via")).unwrap();
    let path = scratch.join("via");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::rename(scratch.join("old"), scratch.join("departed")).unwrap();
    assert!(owner.graph.recheck(deadline(), &cancel).is_err());
    fs::rename(scratch.join("departed"), scratch.join("old")).unwrap();
    fs::write(
        scratch.join("new/unrelated"),
        b"permitted generic directory change",
    )
    .unwrap();
    owner.graph.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn collector_complete_frame_requires_exact_original_invocation_instance() {
    let scratch = Scratch::created("collector-owner-kernel");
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
        other.recheck_collector_controlled(&owner.graph, VerificationControl::unbounded()),
        Err(PresentPathError::Entry(EntryError::Kernel(
            DescriptorNameError::Changed
        )))
    ));
    assert_eq!(count.finish().unwrap(), 3);
}

#[test]
fn collector_complete_frame_checks_original_deadline_after_first_and_final_queries() {
    let scratch = Scratch::created("collector-owner-expiry");
    let path = alias_fixture(&scratch, 1);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let owner = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    for stop in [1, queries(&owner.graph)] {
        let deadline = Instant::now() + Duration::from_millis(100);
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            kernel.recheck_collector_controlled(
                &owner.graph,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(PresentPathError::Entry(EntryError::TimedOut))
        ));
        assert_eq!(queried.get(), stop);
    }
}

fn step_route<'kernel>(kernel: &'kernel Procfs, path: &Path) -> Collector<'kernel> {
    let mut route = Collector::new(kernel, VerificationControl::unbounded()).unwrap();
    route.current = NativeDirectory::open(path).unwrap();
    route
        .directories
        .push(std::sync::Arc::clone(&route.current));
    route
}

#[test]
fn collector_construction_and_each_route_component_keep_original_query_controls() {
    let scratch = Scratch::created("collector-step-controls");
    program(&scratch.join("program"));
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        Collector::new(&kernel, VerificationControl::bounded(deadline(), &cancel)),
        Err(PresentPathError::Entry(EntryError::Cancelled))
    ));
    assert_eq!(count.finish().unwrap(), 0);
    for component in [
        NativeComponent::Root,
        NativeComponent::Current,
        NativeComponent::Parent,
        NativeComponent::Name(OsStr::new("program")),
    ] {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || queried.set(queried.get() + 1);
        step_route(&kernel, &scratch)
            .select_step_controlled(
                component,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
        let total = queried.get();
        assert!(total > 0);
        for stop in 1..=total {
            let mut route = step_route(&kernel, &scratch);
            let cancel = CancellationToken::new();
            let queried = Cell::new(0);
            let hook = || {
                queried.set(queried.get() + 1);
                if queried.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                route.select_step_controlled(
                    component,
                    VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                ),
                Err(PresentPathError::Entry(EntryError::Cancelled))
            ));
            assert_eq!(queried.get(), stop);
        }
    }
}
