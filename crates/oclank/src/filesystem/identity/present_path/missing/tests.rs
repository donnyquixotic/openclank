use super::*;
use crate::filesystem::identity::native::NativeDirectory;
use crate::fixture::Scratch;
use std::error::Error;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}
fn program(path: &Path) {
    fs::write(path, b"unread executable").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
}

#[test]
fn missing_path_preserves_original_intended_component_suffix_and_alias_parent() {
    let scratch = Scratch::created("missing-alias-path");
    fs::create_dir(scratch.join("dir")).unwrap();
    symlink("dir", scratch.join("alias")).unwrap();
    symlink(scratch.join("alias"), scratch.join("absolute")).unwrap();
    let raw = OsStr::from_bytes(b"dir-\xff");
    fs::create_dir(scratch.join(raw)).unwrap();
    symlink(raw, scratch.join("raw-alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = scratch.join("raw-alias/absent/child");
    let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    assert_eq!(selected.existing_parent(), scratch.join(raw));
    assert_eq!(selected.unresolved_suffix(), "child");
    for (name, parent, missing, suffix, links) in [
        ("first/next/last", "", "first", "next/last", 0),
        ("dir/final", "dir", "final", "", 0),
        ("alias/absent/child", "dir", "absent", "child", 1),
        ("absolute/absent/child", "dir", "absent", "child", 2),
    ] {
        let path = scratch.join(name);
        let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        assert_eq!(selected.source().as_str(), path.to_str().unwrap());
        assert_eq!(selected.existing_parent(), scratch.join(parent));
        assert_eq!(selected.missing_name(), missing);
        assert_eq!(selected.unresolved_suffix(), suffix);
        assert_eq!(selected.graph.links.len(), links);
        selected.recheck(deadline(), &cancel).unwrap();
    }
}

#[test]
fn missing_path_never_treats_missing_link_target_as_ordinary_original_absence() {
    let scratch = Scratch::created("missing-link-target");
    fs::create_dir(scratch.join("dir")).unwrap();
    symlink("missing", scratch.join("dangling")).unwrap();
    symlink("dir/missing/next", scratch.join("interior")).unwrap();
    symlink(scratch.join("missing"), scratch.join("absolute")).unwrap();
    symlink("dangling", scratch.join("nested")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for name in [
        "dangling",
        "dangling/suffix",
        "interior",
        "absolute",
        "nested",
    ] {
        assert!(matches!(
            MissingPath::open(literal(&scratch.join(name)), &kernel, deadline(), &cancel),
            Err(MissingPathError::BrokenLink)
        ));
    }
    symlink("dir/./../dir/", scratch.join("resolved")).unwrap();
    let path = scratch.join("resolved/missing");
    let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    assert_eq!(selected.existing_parent(), scratch.join("dir"));
    assert_eq!(selected.missing_name(), "missing");
}

#[test]
fn missing_path_closing_check_rejects_created_component_even_if_whole_input_stays_missing() {
    let scratch = Scratch::created("missing-created");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for kind in ["directory", "dangling", "regular"] {
        let parent = scratch.join(kind);
        fs::create_dir(&parent).unwrap();
        let component = parent.join("absent");
        let path = component.join("still-missing");
        let result =
            MissingPath::open_with(
                literal(&path),
                &kernel,
                deadline(),
                &cancel,
                || match kind {
                    "directory" => fs::create_dir(&component).unwrap(),
                    "dangling" => symlink("unknown", &component).unwrap(),
                    "regular" => fs::write(&component, b"not read").unwrap(),
                    _ => unreachable!(),
                },
            );
        assert!(result.is_err());
        if kind != "regular" {
            require_source_missing(literal(&path), &kernel, deadline(), &cancel).unwrap();
        }
    }
}

#[test]
fn missing_path_alias_replacement_and_departed_parent_invalidate_original_graph() {
    let scratch = Scratch::created("missing-graph-change");
    fs::create_dir(scratch.join("dir")).unwrap();
    fs::create_dir(scratch.join("departed")).unwrap();
    symlink("departed/../dir", scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = scratch.join("alias/absent/child");
    let replace = || {
        fs::remove_file(scratch.join("alias")).unwrap();
        symlink("departed/../dir", scratch.join("alias")).unwrap();
    };
    assert!(matches!(
        MissingPath::open_with(literal(&path), &kernel, deadline(), &cancel, replace),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Changed
        )))
    ));
    let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    replace();
    require_source_missing(literal(&path), &kernel, deadline(), &cancel).unwrap();
    assert!(selected.recheck(deadline(), &cancel).is_err());
    let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::rename(scratch.join("departed"), scratch.join("moved")).unwrap();
    symlink("moved", scratch.join("departed")).unwrap();
    assert!(selected.recheck(deadline(), &cancel).is_err());
}

#[test]
fn missing_path_recheck_retains_exact_missing_component_and_fixed_error_chains() {
    let scratch = Scratch::created("missing-recheck");
    fs::create_dir(scratch.join("dir")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = scratch.join("dir/secret-canary/child");
    let selected = MissingPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::create_dir(scratch.join("dir/secret-canary")).unwrap();
    let error = selected.recheck(deadline(), &cancel).unwrap_err();
    assert_eq!(
        error,
        MissingPathError::Native(PresentPathError::Entry(EntryError::Changed))
    );
    let mut cause: Option<&dyn Error> = Some(&error);
    while let Some(error) = cause {
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("secret-canary"));
            assert!(!text.contains(path.to_str().unwrap()));
        }
        cause = error.source();
    }
}

#[test]
fn missing_path_does_not_reclassify_present_wrong_kind_loop_or_stopped_queries() {
    let scratch = Scratch::created("missing-path-failures");
    program(&scratch.join("program"));
    fs::create_dir(scratch.join("dir")).unwrap();
    symlink("loop", scratch.join("loop")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        MissingPath::open(
            literal(&scratch.join("program")),
            &kernel,
            deadline(),
            &cancel
        ),
        Err(MissingPathError::Changed)
    ));
    for name in ["dir", "loop", "program/child"] {
        assert!(matches!(
            MissingPath::open(literal(&scratch.join(name)), &kernel, deadline(), &cancel),
            Err(MissingPathError::Native(PresentPathError::Endpoint(_)))
        ));
    }
    let mut graph = Collector::new(
        &kernel,
        crate::filesystem::identity::native::control::VerificationControl::unbounded(),
    )
    .unwrap();
    graph.root = NativeDirectory::open(&scratch.join("dir")).unwrap();
    fs::remove_dir(scratch.join("dir")).unwrap();
    assert!(matches!(
        graph.walk_missing(literal(&scratch.join("absent")), deadline(), &cancel),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Io(std::io::ErrorKind::NotFound)
        )))
    ));
    let path = scratch.join("absent");
    assert!(matches!(
        MissingPath::open(literal(&path), &kernel, Instant::now(), &cancel),
        Err(MissingPathError::Native(PresentPathError::Endpoint(
            KernelTargetError::TimedOut
        )))
    ));
    assert!(matches!(
        MissingPath::open_with(literal(&path), &kernel, deadline(), &cancel, || cancel
            .cancel()),
        Err(MissingPathError::Native(PresentPathError::Endpoint(
            KernelTargetError::Cancelled
        )))
    ));
    assert!(matches!(
        MissingPath::open(literal(&path), &kernel, deadline(), &cancel),
        Err(MissingPathError::Native(PresentPathError::Endpoint(
            KernelTargetError::Cancelled
        )))
    ));
}

#[test]
fn missing_path_checks_cancellation_after_the_actual_missing_lookup() {
    let scratch = Scratch::created("missing-final-lookup-stop");
    let path = scratch.join("missing");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut queried = false;
    assert_eq!(
        require_source_missing_with(literal(&path), &kernel, deadline(), &cancel, || {
            queried = true;
            cancel.cancel();
        }),
        Err(MissingPathError::Native(PresentPathError::Entry(
            EntryError::Cancelled
        )))
    );
    assert!(queried);
}
