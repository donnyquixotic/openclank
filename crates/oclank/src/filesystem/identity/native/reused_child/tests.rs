use super::*;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn opening_queries(parent: &NativeDirectory, original: &NativeDirectory, kernel: &Procfs) -> u64 {
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let hook = || count.set(count.get() + 1);
    kernel
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ))
        .unwrap();
    let invocation = count.get();
    count.set(0);
    graph::verify_roots_controlled(
        [parent, original],
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    invocation + count.get() / 2
}

#[test]
fn reused_directory_requires_exact_original_recipe_before_native_work() {
    let scratch = Scratch::created("reuse-directory-context");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let other = NativeDirectory::open(&scratch).unwrap();
    let original = parent.open_child(OsStr::new("d")).unwrap();
    let ambient = NativeDirectory::open(&scratch.join("d")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for (parent, name, original) in [
        (&other, OsStr::new("d"), &original),
        (&parent, OsStr::new("other"), &original),
        (&parent, OsStr::new("d"), &ambient),
    ] {
        let count = Cell::new(0);
        let hook = || count.set(count.get() + 1);
        assert_eq!(
            kernel.recheck_reused_directory(
                parent,
                name,
                original,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(EntryError::Changed)
        );
        assert_eq!(count.get(), 0);
    }
}

fn select_original(scratch: &Scratch, original: bool) {
    let (departed, selected) = if original {
        ("candidate", "original")
    } else {
        ("original", "candidate")
    };
    fs::rename(scratch.join("d"), scratch.join(departed)).unwrap();
    fs::rename(scratch.join(selected), scratch.join("d")).unwrap();
}

#[test]
fn reused_directory_compares_held_objects_when_each_name_query_can_observe_its_original() {
    let scratch = Scratch::created("reuse-directory-held-object");
    fs::create_dir(scratch.join("d")).unwrap();
    fs::create_dir(scratch.join("candidate")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let original = parent.open_child(OsStr::new("d")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let before = opening_queries(&parent, &original, &kernel);
    let count = Cell::new(0);
    let hook = || {
        count.set(count.get() + 1);
        let at = count.get();
        if at == before || at == before + 2 || at == before + 8 {
            select_original(&scratch, false);
        }
        if at == before + 1 || at == before + 3 || at == before + 9 {
            select_original(&scratch, true);
        }
    };
    assert_eq!(
        kernel.recheck_reused_directory(
            &parent,
            OsStr::new("d"),
            &original,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(EntryError::Changed)
    );
    assert_eq!(count.get(), before + 7);
    original.recheck().unwrap();
}

#[test]
fn reused_directory_refuses_a_temporary_alias_even_when_it_targets_the_original_object() {
    let scratch = Scratch::created("reuse-directory-no-follow");
    fs::create_dir(scratch.join("d")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let original = parent.open_child(OsStr::new("d")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let before = opening_queries(&parent, &original, &kernel);
    let count = Cell::new(0);
    let hook = || {
        count.set(count.get() + 1);
        if count.get() == before {
            fs::rename(scratch.join("d"), scratch.join("retired")).unwrap();
            std::os::unix::fs::symlink("retired", scratch.join("d")).unwrap();
        }
        if count.get() == before + 1 {
            fs::remove_file(scratch.join("d")).unwrap();
            fs::rename(scratch.join("retired"), scratch.join("d")).unwrap();
        }
    };
    assert_eq!(
        kernel.recheck_reused_directory(
            &parent,
            OsStr::new("d"),
            &original,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(EntryError::Changed)
    );
    assert_eq!(count.get(), before + 1);
    original.recheck().unwrap();
}
