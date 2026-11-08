use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::layout::LayoutError;
use crate::filesystem::identity::metadata::target::BacklinkError;
use crate::filesystem::identity::metadata::{LocatorFile, MetadataError, MetadataFile};
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture(scratch: &Scratch, depth: usize) -> Result<LinkedGitLayout, Box<dyn std::error::Error>> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("root-alias"))?;
    let mut root = DirectoryIdentity::open(&scratch.join("root-alias"))?;
    for _ in 0..depth {
        fs::create_dir(Path::new(root.recorded_path()).join("d"))?;
        root = root.open_child(OsStr::new("d"))?;
    }
    let root_path = Path::new(root.recorded_path());
    let private = root_path.join("main/.git/worktrees/branch");
    fs::create_dir_all(&private)?;
    fs::create_dir_all(root_path.join("main/.git/objects"))?;
    fs::create_dir(root_path.join("branch"))?;
    for path in [
        root_path.join("main/.git/HEAD"),
        root_path.join("main/.git/config"),
        private.join("HEAD"),
    ] {
        fs::write(path, vec![0xff; 16_384])?;
    }
    symlink(&private, root_path.join("private-alias"))?;
    symlink(root_path.join("main/.git"), root_path.join("common-alias"))?;
    symlink(
        root_path.join("branch/.git"),
        root_path.join("target-alias"),
    )?;
    fs::write(
        root_path.join("branch/.git"),
        b"gitdir: ../private-alias\r\n",
    )?;
    fs::write(
        private.join("commondir"),
        root_path
            .join("common-alias")
            .as_os_str()
            .as_encoded_bytes(),
    )?;
    fs::write(
        private.join("gitdir"),
        root_path
            .join("target-alias")
            .as_os_str()
            .as_encoded_bytes(),
    )?;
    Ok(LinkedGitLayout::open(
        &root.open_child(OsStr::new("branch"))?,
    )?)
}

fn inventory(layout: &LinkedGitLayout) -> usize {
    let mut nodes = HashSet::new();
    for root in [
        &layout.worktree.native,
        &layout.private.native,
        &layout.private_slot.native,
        &layout.resolved_common.native,
    ]
    .into_iter()
    .map(AsRef::as_ref)
    .chain(layout.common.original_directories())
    {
        let mut next = Some(root);
        while let Some(node) = next {
            nodes.insert(std::ptr::from_ref(node));
            next = node.original_anchor();
        }
    }
    nodes.len()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn is_cancelled(error: &LinkedError) -> bool {
    matches!(
        error,
        LinkedError::Identity(IdentityError::Verification(VerificationError::Cancelled))
            | LinkedError::Metadata(MetadataError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
            | LinkedError::Layout(
                LayoutError::Identity(IdentityError::Verification(VerificationError::Cancelled))
                    | LayoutError::Metadata(MetadataError::Identity(IdentityError::Verification(
                        VerificationError::Cancelled
                    )))
            )
            | LinkedError::Backlink(
                BacklinkError::Identity(IdentityError::Verification(VerificationError::Cancelled))
                    | BacklinkError::Metadata(MetadataError::Identity(
                        IdentityError::Verification(VerificationError::Cancelled)
                    ))
            )
    )
}

#[test]
fn linked_frame_counts_complete_original_union_without_physical_object_deduplication() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("linked-frame-count");
        let mut layout = fixture(&scratch, depth).unwrap();
        let n = inventory(&layout);
        assert_eq!(n, depth + 9);
        let originals: Vec<_> = layout
            .locators()
            .into_iter()
            .map(|locator| locator.bytes().to_vec())
            .collect();
        for _ in 0..2 {
            let seen = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            layout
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
            assert_eq!(count.entries, 13);
            assert_eq!(seen.get(), 2 * fixture_local_queries() * n + 70);
            let count = OpenCountScope::start().unwrap();
            layout.recheck().unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 13);
        }
        for (locator, original) in layout.locators().into_iter().zip(originals) {
            assert_eq!(locator.bytes(), original);
        }
        for path in [
            Path::new(layout.private.recorded_path()).join("HEAD"),
            Path::new(layout.common.git().recorded_path()).join("HEAD"),
            Path::new(layout.common.git().recorded_path()).join("config"),
        ] {
            fs::write(path, b"opaque body changed in place").unwrap();
        }
        layout.recheck().unwrap();
    }
}

#[test]
fn linked_frame_controls_every_actual_query_and_preempted_attempt_has_no_io() {
    let scratch = Scratch::created("linked-frame-controls");
    let mut layout = fixture(&scratch, 0).unwrap();
    for stop in 1..=(18 * fixture_local_queries() + 70) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = layout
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
        &layout
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn linked_frame_closes_each_original_namespace_despite_equal_physical_counterparts() {
    for change in [
        "root-alias",
        "private-alias",
        "common-alias",
        "objects",
        "unrelated",
    ] {
        let scratch = Scratch::created("linked-frame-close");
        let mut layout = fixture(&scratch, 0).unwrap();
        let root = Path::new(layout.worktree.recorded_path()).parent().unwrap();
        let path = match change {
            "root-alias" => scratch.join(change),
            "objects" | "unrelated" => {
                Path::new(layout.common.git().recorded_path()).join("objects")
            }
            _ => root.join(change),
        };
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let result = layout.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                seen.set(seen.get() + 1);
                if seen.get() != (9 * fixture_local_queries() + 70) {
                    return;
                }
                match change {
                    "unrelated" => {
                        fs::write(path.join("child"), b"unrelated directory content").unwrap();
                    }
                    "objects" => {
                        fs::rename(&path, path.with_file_name("old")).unwrap();
                        fs::create_dir(&path).unwrap();
                    }
                    _ => {
                        fs::remove_file(&path).unwrap();
                        fs::create_dir(&path).unwrap();
                    }
                }
                fired.set(true);
            },
        ));
        assert!(fired.get());
        if change == "unrelated" {
            result.unwrap();
            assert_eq!(seen.get(), (18 * fixture_local_queries() + 70));
        } else {
            assert!(matches!(result, Err(LinkedError::Identity(_))), "{change}");
        }
    }
}

#[test]
fn linked_frame_requires_original_locator_parent_and_role_before_any_native_io() {
    for slot in 0..3 {
        for wrong_parent in [false, true] {
            let scratch = Scratch::created("linked-frame-roles");
            let mut layout = fixture(&scratch, 0).unwrap();
            let parent = if slot == 0 {
                &layout.worktree
            } else {
                &layout.private
            };
            let fresh = DirectoryIdentity::open(Path::new(parent.recorded_path())).unwrap();
            let original_kind = [
                LocatorKind::Worktree,
                LocatorKind::CommonDirectory,
                LocatorKind::Backlink,
            ][slot];
            let kind = if wrong_parent {
                original_kind
            } else if slot == 0 {
                LocatorKind::CommonDirectory
            } else {
                LocatorKind::Worktree
            };
            if !wrong_parent {
                let (name, bytes) = if slot == 0 {
                    ("commondir", "..")
                } else {
                    (".git", "gitdir: ..")
                };
                fs::write(Path::new(parent.recorded_path()).join(name), bytes).unwrap();
            }
            let locator =
                LocatorFile::open(if wrong_parent { &fresh } else { parent }, kind).unwrap();
            match slot {
                0 => layout.pointer = locator,
                1 => layout.commondir = locator,
                _ => layout.backlink = locator,
            }
            let count = OpenCountScope::start().unwrap();
            assert!(matches!(
                layout.recheck(),
                Err(LinkedError::Metadata(MetadataError::Changed))
            ));
            assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        }
    }
    for wrong_parent in [false, true] {
        let scratch = Scratch::created("linked-frame-head-role");
        let mut layout = fixture(&scratch, 0).unwrap();
        let fresh = DirectoryIdentity::open(Path::new(layout.private.recorded_path())).unwrap();
        fs::write(
            Path::new(layout.private.recorded_path()).join("config"),
            b"opaque",
        )
        .unwrap();
        layout.head = MetadataFile::open(
            if wrong_parent {
                &fresh
            } else {
                &layout.private
            },
            if wrong_parent {
                MetadataKind::Head
            } else {
                MetadataKind::Config
            },
        )
        .unwrap();
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            layout.recheck(),
            Err(LinkedError::Metadata(MetadataError::Changed))
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
}

#[test]
fn linked_frame_preserves_locator_mismatch_and_native_failure_before_later_checks() {
    for (name, failure, stop) in [
        (".git", "mismatch", (9 * fixture_local_queries() + 7)),
        (".git", "missing", (9 * fixture_local_queries() + 1)),
        ("commondir", "missing", (9 * fixture_local_queries() + 12)),
        ("gitdir", "missing", (9 * fixture_local_queries() + 23)),
    ] {
        let scratch = Scratch::created("linked-frame-first-error");
        let mut layout = fixture(&scratch, 0).unwrap();
        let path = if name == ".git" {
            Path::new(layout.worktree.recorded_path()).join(name)
        } else {
            Path::new(layout.private.recorded_path()).join(name)
        };
        if failure == "mismatch" {
            fs::write(path, b"gitdir: changed").unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = layout
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop && failure != "mismatch" {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        if failure == "mismatch" {
            assert!(matches!(
                error,
                LinkedError::Metadata(MetadataError::Changed)
            ));
        } else {
            assert!(
                matches!(error, LinkedError::Metadata(MetadataError::Io(error)) if error.kind()==io::ErrorKind::NotFound)
            );
        }
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn linked_frame_keeps_original_deadline_at_first_locator_and_final_complete_closing() {
    for stop in [
        (9 * fixture_local_queries() + 1),
        (18 * fixture_local_queries() + 70),
    ] {
        let scratch = Scratch::created("linked-frame-deadline");
        let mut layout = fixture(&scratch, 0).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = layout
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
            LinkedError::Identity(IdentityError::Verification(VerificationError::TimedOut))
                | LinkedError::Metadata(MetadataError::Identity(IdentityError::Verification(
                    VerificationError::TimedOut
                )))
        ));
        assert_eq!(seen.get(), stop);
    }
}
