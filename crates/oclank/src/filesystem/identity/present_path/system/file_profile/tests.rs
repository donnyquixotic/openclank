use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::native::fixture_metadata_enabled;
use crate::filesystem::identity::procfs::Procfs;
use crate::filesystem::identity::symlink::SymlinkMetadataError;
use crate::fixture::Scratch;
use oclank_core::permissions::LiteralCommandSelector;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}
fn count_queries(run: impl FnOnce(VerificationControl<'_>)) -> u64 {
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let hook = || count.set(count.get() + 1);
    run(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &hook,
    ));
    count.get()
}
fn queries(path: &PresentPath<'_, '_>) -> u64 {
    count_queries(|control| {
        path.graph
            .kernel
            .observe_installation_file(path, control)
            .unwrap();
    })
}
fn native_queries(path: &PresentPath<'_, '_>) -> u64 {
    count_queries(|control| {
        graph::verify_roots_controlled(
            path.graph
                .native_roots()
                .chain([path.final_entry.native_parent()]),
            control,
            |checked| checked.checkpoint(),
        )
        .unwrap();
    })
}
fn invocation_queries(kernel: &Procfs) -> u64 {
    count_queries(|control| kernel.recheck_controlled(control).unwrap())
}
fn nodes(path: &PresentPath<'_, '_>) -> u64 {
    let mut pending: Vec<_> = path
        .graph
        .native_roots()
        .chain([path.final_entry.native_parent()])
        .collect();
    let mut found = HashSet::new();
    while let Some(node) = pending.pop() {
        if found.insert(std::ptr::from_ref(node))
            && let Some(anchor) = node.original_anchor()
        {
            pending.push(anchor);
        }
    }
    u64::try_from(found.len()).unwrap()
}
fn cancelled(error: SystemPathError) -> bool {
    matches!(
        error,
        SystemPathError::Present(
            PresentPathError::Entry(EntryError::Cancelled)
                | PresentPathError::Endpoint(KernelTargetError::Cancelled)
                | PresentPathError::Link(SymlinkMetadataError::Cancelled)
        )
    )
}

#[test]
fn file_acquisition_keeps_both_local_cuts_in_one_fresh_complete_owner() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in [Path::new("/usr/bin/git"), Path::new("/bin/git")] {
        let path = PresentPath::open(literal(source), &kernel, deadline(), &cancel).unwrap();
        let cold = count_queries(|control| kernel.recheck_present_path(&path, control).unwrap());
        let links = u64::try_from(path.graph.links.len()).unwrap();
        assert_eq!(
            queries(&path),
            2 * cold
                - 2 * invocation_queries(&kernel)
                - native_queries(&path)
                - 2 * (links + 1)
                - 3
                + 2
        );
        let expected = rustix::fs::fstat(path.final_entry.descriptor())
            .unwrap()
            .st_mode;
        for _ in 0..2 {
            let count = OpenCountScope::start().unwrap();
            assert_eq!(
                kernel.observe_installation_file(
                    &path,
                    VerificationControl::bounded(deadline(), &cancel)
                ),
                Ok(expected)
            );
            assert_eq!(
                count.finish().unwrap(),
                2 * u64::try_from(fixture_local_opens()).unwrap() * nodes(&path) + 6
            );
        }
    }
}

#[test]
fn file_acquisition_samples_controls_at_every_query_and_first_and_final_deadlines() {
    let kernel = Procfs::open().unwrap();
    let path = PresentPath::open(
        literal(Path::new("/bin/git")),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    let total = queries(&path);
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            if n.get() == stop {
                cancel.cancel();
            }
        };
        let result = kernel.observe_installation_file(
            &path,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        );
        assert!(cancelled(result.unwrap_err()));
        assert_eq!(n.get(), stop);
    }
    for stop in [1, total] {
        let cancel = CancellationToken::new();
        let end = Instant::now() + Duration::from_millis(50);
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            if n.get() == stop {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            kernel.observe_installation_file(
                &path,
                VerificationControl::with_query_hook(end, &cancel, &hook)
            ),
            Err(SystemPathError::Present(
                PresentPathError::Entry(EntryError::TimedOut)
                    | PresentPathError::Endpoint(KernelTargetError::TimedOut)
            ))
        ));
        assert_eq!(n.get(), stop);
    }
}

#[test]
fn file_acquisition_refuses_a_different_invocation_before_io() {
    let kernel = Procfs::open().unwrap();
    let other = Procfs::open().unwrap();
    let path = PresentPath::open(
        literal(Path::new("/usr/bin/git")),
        &kernel,
        deadline(),
        &CancellationToken::new(),
    )
    .unwrap();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        other.observe_installation_file(&path, VerificationControl::unbounded()),
        Err(SystemPathError::Present(PresentPathError::Entry(
            EntryError::Changed
        )))
    );
    assert_eq!(count.finish().unwrap(), 0);
}

#[test]
fn file_acquisition_rechecks_alias_after_actual_file_queries() {
    let scratch = Scratch::created("file-profile-alias");
    let source = scratch.join("program");
    symlink("/usr/bin/git", &source).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = PresentPath::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
    let cold = count_queries(|control| kernel.recheck_present_path(&path, control).unwrap());
    let links = u64::try_from(path.graph.links.len()).unwrap();
    let local =
        cold - 2 * invocation_queries(&kernel) - native_queries(&path) - 2 * (links + 1) - 3;
    let first_file = invocation_queries(&kernel) + native_queries(&path) / 2 + local + 1;
    for stop in [first_file, first_file + 1] {
        let path = PresentPath::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
        let n = Cell::new(0);
        let hook = || {
            n.set(n.get() + 1);
            if n.get() == stop {
                fs::rename(&source, scratch.join("retired")).unwrap();
                symlink("/usr/bin/git", &source).unwrap();
            }
        };
        assert!(
            kernel
                .observe_installation_file(
                    &path,
                    VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                )
                .is_err()
        );
        assert!(n.get() > stop);
        fs::remove_file(&source).unwrap();
        fs::rename(scratch.join("retired"), &source).unwrap();
        assert!(
            kernel
                .observe_installation_file(&path, VerificationControl::bounded(deadline(), &cancel))
                .is_err()
        );
        let fresh = PresentPath::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
        assert!(
            kernel
                .observe_installation_file(
                    &fresh,
                    VerificationControl::bounded(deadline(), &cancel)
                )
                .is_ok()
        );
    }
}

#[test]
fn file_acquisition_closes_transient_handles_before_held_names_and_endpoint_tail() {
    fn descriptors() -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .try_fold(0, |count, entry| entry.map(|_| count + 1))
            .unwrap()
    }
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path =
        PresentPath::open(literal(Path::new("/bin/git")), &kernel, deadline(), &cancel).unwrap();
    let total = queries(&path);
    let held = 2 * (u64::try_from(path.graph.links.len()).unwrap() + 1);
    let last_kernel = total - 3;
    let last_native = last_kernel - invocation_queries(&kernel) - held;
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
        if (last_native + 1..=last_native + held).contains(&query) || query > last_kernel {
            assert_eq!(descriptors(), original);
        }
    };
    kernel
        .observe_installation_file(
            &path,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    assert_eq!(n.get(), total);
    assert_eq!(descriptors(), original);
}

#[test]
fn file_acquisition_applies_actual_native_profile_before_returning_a_mode() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::created("file-profile-refusal");
    let source = scratch.join("program");
    fs::write(&source, b"unread metadata fixture").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o777)).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = PresentPath::open(literal(&source), &kernel, deadline(), &cancel).unwrap();
    let filesystem = rustix::fs::fstatfs(path.final_entry.descriptor()).unwrap();
    let expected = if filesystem.f_type == 0xef53 {
        SystemPathError::FileAccess
    } else {
        SystemPathError::UnsupportedFile
    };
    assert_eq!(
        kernel.observe_installation_file(&path, VerificationControl::bounded(deadline(), &cancel)),
        Err(expected)
    );
}
