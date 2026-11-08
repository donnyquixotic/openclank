use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::layout::LayoutError;
use crate::filesystem::identity::marker::MarkerError;
use crate::filesystem::identity::metadata::MetadataError;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn ordinary(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path.join(".git/objects"))?;
    fs::write(path.join(".git/HEAD"), vec![0xff; 16_384])?;
    fs::write(path.join(".git/config"), vec![0xff; 16_384])
}

fn fixture(
    scratch: &Scratch,
    depth: usize,
) -> Result<RepositoryDiscovery, Box<dyn std::error::Error>> {
    let root = scratch.join("main");
    ordinary(&root)?;
    let mut invocation = root;
    for _ in 0..depth {
        invocation.push("d");
        fs::create_dir(&invocation)?;
    }
    symlink(&invocation, scratch.join("invocation-alias"))?;
    Ok(RepositoryDiscovery::within_fixture(
        &scratch.join("invocation-alias"),
        scratch,
    )?)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn is_cancelled(error: &DiscoveryError) -> bool {
    matches!(
        error,
        DiscoveryError::Identity(IdentityError::Verification(VerificationError::Cancelled))
            | DiscoveryError::Marker(
                MarkerError::Identity(IdentityError::Verification(VerificationError::Cancelled))
                    | MarkerError::Ordinary(
                        LayoutError::Identity(IdentityError::Verification(
                            VerificationError::Cancelled
                        )) | LayoutError::Metadata(MetadataError::Identity(
                            IdentityError::Verification(VerificationError::Cancelled)
                        ))
                    )
            )
    )
}

#[test]
fn discovery_frame_counts_complete_original_union_and_keeps_all_inclusive_markers() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("discovery-frame-count");
        let mut discovery = fixture(&scratch, depth).unwrap();
        let n = depth + 4;
        assert_eq!(discovery.ancestor_paths().count(), depth + 2);
        let originals: Vec<_> = discovery.ancestor_paths().map(str::to_owned).collect();
        for _ in 0..2 {
            let seen = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            discovery
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| seen.set(seen.get() + 1),
                ))
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 2);
            assert_eq!(seen.get(), 2 * fixture_local_queries() * n + depth + 14);
            let count = OpenCountScope::start().unwrap();
            discovery.recheck().unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 2);
        }
        assert_eq!(
            discovery.ancestor_paths().collect::<Vec<_>>(),
            originals.iter().map(String::as_str).collect::<Vec<_>>()
        );
        fs::write(scratch.join("main/.git/HEAD"), b"different opaque body").unwrap();
        fs::write(scratch.join("main/.git/config"), b"different opaque body").unwrap();
        discovery.recheck().unwrap();
    }
}

#[test]
fn discovery_frame_controls_every_actual_query_and_preempted_input_has_zero_io() {
    let scratch = Scratch::created("discovery-frame-controls");
    let mut discovery = fixture(&scratch, 0).unwrap();
    for stop in 1..=(8 * fixture_local_queries() + 14) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = discovery
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert!(is_cancelled(&error), "query{stop}: {error}");
        assert_eq!(seen.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(is_cancelled(
        &discovery
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn discovery_frame_closes_first_observation_after_last_marker_and_keeps_unrelated_children_valid() {
    for change in ["invocation", "repository", "objects", "unrelated"] {
        let scratch = Scratch::created("discovery-frame-close");
        let mut discovery = fixture(&scratch, 0).unwrap();
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let result = discovery.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                seen.set(seen.get() + 1);
                if seen.get() != (4 * fixture_local_queries() + 14) {
                    return;
                }
                match change {
                    "invocation" => {
                        fs::remove_file(scratch.join("invocation-alias")).unwrap();
                        fs::create_dir(scratch.join("invocation-alias")).unwrap();
                    }
                    "repository" => {
                        fs::rename(scratch.join("main"), scratch.join("old")).unwrap();
                        ordinary(&scratch.join("main")).unwrap();
                    }
                    "objects" => {
                        fs::rename(
                            scratch.join("main/.git/objects"),
                            scratch.join("main/.git/old"),
                        )
                        .unwrap();
                        fs::create_dir(scratch.join("main/.git/objects")).unwrap();
                    }
                    _ => fs::write(scratch.join("main/unrelated"), b"ordinary child").unwrap(),
                }
                fired.set(true);
            },
        ));
        assert!(fired.get());
        if change == "unrelated" {
            result.unwrap();
            assert_eq!(seen.get(), (8 * fixture_local_queries() + 14));
        } else {
            assert!(
                matches!(result, Err(DiscoveryError::Identity(_))),
                "{change}"
            );
        }
    }
}

#[test]
fn discovery_frame_keeps_late_outer_appearance_and_native_failure_before_control_or_later_io() {
    for failure in ["outer", "outer-cancel", "missing-head"] {
        let scratch = Scratch::created("discovery-frame-first-error");
        let mut discovery = fixture(&scratch, 0).unwrap();
        if failure == "missing-head" {
            fs::remove_file(scratch.join("main/.git/HEAD")).unwrap();
        }
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let error = discovery
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == (4 * fixture_local_queries()) && failure != "missing-head" {
                        fs::write(scratch.join(".git"), b"new outer marker").unwrap();
                        fired.set(true);
                    }
                    if (seen.get() == (4 * fixture_local_queries() + 1)
                        && failure == "missing-head")
                        || (seen.get() == (4 * fixture_local_queries() + 14)
                            && failure == "outer-cancel")
                    {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        match failure {
            "missing-head" => {
                assert!(
                    matches!(error, DiscoveryError::Marker(MarkerError::Ordinary(LayoutError::Metadata(MetadataError::Io(error)))) if error.kind()==io::ErrorKind::NotFound)
                );
                assert_eq!(seen.get(), (4 * fixture_local_queries() + 1));
            }
            "outer-cancel" => {
                assert!(fired.get());
                assert!(is_cancelled(&error));
                assert_eq!(seen.get(), (4 * fixture_local_queries() + 14));
            }
            _ => {
                assert!(fired.get());
                assert!(matches!(
                    error,
                    DiscoveryError::Marker(MarkerError::Appeared)
                ));
                assert_eq!(seen.get(), (4 * fixture_local_queries() + 14));
            }
        }
        assert!(matches!(
            discovery.markers.last(),
            Some(GitMarker::Absent(_))
        ));
    }
}

#[test]
fn discovery_frame_requires_original_selected_scope_even_when_all_named_nodes_are_valid() {
    let scratch = Scratch::created("discovery-frame-scope");
    let mut discovery = fixture(&scratch, 0).unwrap();
    let other = scratch.join("other");
    ordinary(&other).unwrap();
    let other = RepositoryDiscovery::within_fixture(&other, &scratch).unwrap();
    assert!(!Arc::ptr_eq(
        &discovery.roots.repository,
        &other.roots.repository
    ));
    discovery.roots = other.roots;
    assert!(matches!(
        discovery.recheck(),
        Err(DiscoveryError::ScopeConflict)
    ));
    assert_eq!(
        discovery.repository().recorded_path(),
        scratch.join("other").to_str().unwrap()
    );
}

#[test]
fn discovery_frame_keeps_original_deadline_at_first_marker_and_global_closing() {
    for stop in [
        (4 * fixture_local_queries() + 1),
        (8 * fixture_local_queries() + 14),
    ] {
        let scratch = Scratch::created("discovery-frame-deadline");
        let mut discovery = fixture(&scratch, 0).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = discovery
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            DiscoveryError::Identity(IdentityError::Verification(VerificationError::TimedOut))
                | DiscoveryError::Marker(MarkerError::Ordinary(LayoutError::Metadata(
                    MetadataError::Identity(IdentityError::Verification(
                        VerificationError::TimedOut
                    ))
                )))
        ));
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn discovery_frame_composes_nested_linked_and_ordinary_markers_with_distinct_original_allocations()
{
    let scratch = Scratch::created("discovery-frame-linked");
    let root = scratch.join("main");
    ordinary(&root).unwrap();
    let worktree = root.join("nested/branch");
    let private = root.join(".git/worktrees/branch");
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(worktree.join("deep")).unwrap();
    fs::write(
        worktree.join(".git"),
        b"gitdir: ../../.git/worktrees/branch",
    )
    .unwrap();
    fs::write(private.join("HEAD"), b"opaque").unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(
        private.join("gitdir"),
        worktree.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let mut discovery =
        RepositoryDiscovery::within_fixture(&worktree.join("deep"), &scratch).unwrap();
    assert_eq!(discovery.ancestor_paths().count(), 5);
    let seen = Cell::new(0);
    let count = OpenCountScope::start().unwrap();
    discovery
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| seen.set(seen.get() + 1),
        ))
        .unwrap();
    let count = count.finish_counts().unwrap();
    assert_eq!(
        count.directories,
        u64::try_from(28 * fixture_local_opens()).unwrap()
    );
    assert_eq!(count.entries, 15);
    assert_eq!(seen.get(), (28 * fixture_local_queries() + 90));
    discovery.recheck().unwrap();
    for stop in 1..=(28 * fixture_local_queries() + 90) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let result = discovery.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                seen.set(seen.get() + 1);
                if seen.get() == stop {
                    cancel.cancel();
                }
            },
        ));
        assert!(result.is_err());
        assert!(cancel.is_cancelled());
        assert_eq!(seen.get(), stop);
    }
    for path in [
        worktree.join(".git"),
        private.join("commondir"),
        private.join("gitdir"),
    ] {
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"changed original body").unwrap();
        assert!(discovery.recheck().is_err());
        fs::write(path, original).unwrap();
        discovery.recheck().unwrap();
    }
}

#[test]
fn discovery_frame_scope_agreement_compares_held_objects_even_when_names_match() {
    for replace_repository in [false, true] {
        let scratch = Scratch::created("discovery-frame-native-pair");
        let root = scratch.join("main");
        ordinary(&root).unwrap();
        let original_directory = DirectoryIdentity::open(&root).unwrap();
        let original_marker = GitMarker::open(&original_directory).unwrap();
        let original = SelectedRoots::new(&super::super::marker_roots(&original_marker).unwrap());
        if replace_repository {
            fs::rename(&root, scratch.join("old")).unwrap();
            fs::create_dir(&root).unwrap();
            fs::rename(scratch.join("old/.git"), root.join(".git")).unwrap();
        } else {
            fs::rename(root.join(".git"), root.join("old-git")).unwrap();
            ordinary(&root).unwrap();
        }
        let current_directory = DirectoryIdentity::open(&root).unwrap();
        let current_marker = GitMarker::open(&current_directory).unwrap();
        let current = super::super::marker_roots(&current_marker).unwrap();
        let seen = Cell::new(0);
        let result = original.require_shared_controlled(
            current.repository,
            current.common,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                seen.set(seen.get() + 1);
            }),
        );
        assert!(matches!(result, Err(DiscoveryError::ScopeConflict)));
        assert_eq!(seen.get(), if replace_repository { 2 } else { 4 });
    }
}
