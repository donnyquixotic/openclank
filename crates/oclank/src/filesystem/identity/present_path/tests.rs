use super::*;
use crate::fixture::Scratch;
use std::error::Error;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn program(path: &Path) {
    fs::write(path, b"unread executable fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
}

fn literal(path: &Path) -> LiteralCommandSelector<'_> {
    LiteralCommandSelector::compile(path.to_str().unwrap()).unwrap()
}

#[test]
fn present_path_retains_direct_relative_nested_and_absolute_alias_graphs() {
    let scratch = Scratch::created("present-path");
    fs::create_dir(scratch.join("dir")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    program(&scratch.join("program"));
    program(&scratch.join("other/program"));
    symlink("../program", scratch.join("dir/relative")).unwrap();
    symlink(scratch.join("dir"), scratch.join("absolute")).unwrap();
    symlink("absolute/./relative", scratch.join("nested")).unwrap();
    // The parent step follows the selected directory, not the link's lexical parent.
    symlink("other/../dir", scratch.join("redirect")).unwrap();
    symlink("redirect/../program", scratch.join("up")).unwrap();
    fs::create_dir(scratch.join("other/deep")).unwrap();
    symlink("other/deep", scratch.join("jump")).unwrap();
    symlink("jump/../program", scratch.join("physical-up")).unwrap();
    symlink(
        format!("/../..{}", scratch.join("program").display()),
        scratch.join("root-up"),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for (name, aliases) in [
        ("program", 0),
        ("dir/relative", 1),
        ("nested", 3),
        ("up", 2),
    ] {
        let path = scratch.join(name);
        let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        assert_eq!(selected.source().as_str(), path.to_str().unwrap());
        assert_eq!(selected.canonical_path(), scratch.join("program"));
        assert_eq!(selected.graph.links.len(), aliases);
        assert_eq!(selected.final_entry.entry_path(), selected.canonical_path());
        assert!(!selected.graph.directories.is_empty());
        selected.recheck(deadline(), &cancel).unwrap();
        let mut byte = [0];
        assert!(rustix::io::read(selected.final_entry.descriptor(), &mut byte).is_err());
    }
    let path = scratch.join("physical-up");
    let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    assert_eq!(selected.canonical_path(), scratch.join("other/program"));
    let path = scratch.join("root-up");
    let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    assert_eq!(selected.canonical_path(), scratch.join("program"));
}

#[test]
fn present_path_alias_targets_preserve_suffix_terminal_directory_and_native_bytes() {
    let scratch = Scratch::created("present-native-targets");
    let raw_name = OsStr::from_bytes(b"program-\xff");
    program(&scratch.join(raw_name));
    fs::create_dir(scratch.join("dir")).unwrap();
    symlink(raw_name, scratch.join("raw")).unwrap();
    symlink("./dir/", scratch.join("directory")).unwrap();
    symlink("../raw", scratch.join("dir/program")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for name in ["raw", "directory/program"] {
        let path = scratch.join(name);
        let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
        assert_eq!(selected.canonical_path(), scratch.join(raw_name));
        assert_eq!(
            selected.graph.links.last().unwrap().metadata.target(),
            raw_name
        );
        selected.recheck(deadline(), &cancel).unwrap();
    }
    symlink("raw/", scratch.join("file-slash")).unwrap();
    assert!(
        PresentPath::open(
            literal(&scratch.join("file-slash")),
            &kernel,
            deadline(),
            &cancel
        )
        .is_err()
    );
}

#[test]
fn present_path_rejects_same_target_alias_replacement_before_return_and_later() {
    let scratch = Scratch::created("present-alias-change");
    program(&scratch.join("program"));
    symlink("program", scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = scratch.join("alias");
    let replace_alias = || {
        fs::remove_file(&path).unwrap();
        symlink("program", &path).unwrap();
    };
    assert!(matches!(
        PresentPath::open_with(literal(&path), &kernel, deadline(), &cancel, replace_alias),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    replace_alias();
    // Whole-input endpoint equality alone cannot detect this replacement.
    selected.endpoint.recheck(deadline(), &cancel).unwrap();
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(PresentPathError::Entry(EntryError::Changed))
    );
}

#[test]
fn present_path_keeps_original_final_object_and_every_departed_directory() {
    let scratch = Scratch::created("present-object-change");
    fs::create_dir(scratch.join("departed")).unwrap();
    program(&scratch.join("program"));
    symlink("departed/../program", scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let path = scratch.join("alias");
    let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::rename(scratch.join("departed"), scratch.join("moved")).unwrap();
    symlink("moved", scratch.join("departed")).unwrap();
    selected.endpoint.recheck(deadline(), &cancel).unwrap();
    assert!(selected.recheck(deadline(), &cancel).is_err());
    let selected = PresentPath::open(literal(&path), &kernel, deadline(), &cancel).unwrap();
    fs::rename(scratch.join("program"), scratch.join("original")).unwrap();
    program(&scratch.join("program"));
    assert!(selected.recheck(deadline(), &cancel).is_err());
}

#[test]
fn present_path_failures_never_provide_inactivity_and_errors_omit_input() {
    let scratch = Scratch::created("present-path-failures");
    symlink("missing-secret-canary", scratch.join("dangling")).unwrap();
    symlink("loop", scratch.join("loop")).unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        scratch.join("fifo"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    program(&scratch.join("program"));
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for name in [
        "missing-secret-canary",
        "dangling",
        "loop",
        "directory",
        "fifo",
        "program/child",
    ] {
        let path = scratch.join(name);
        let Err(error) = PresentPath::open(literal(&path), &kernel, deadline(), &cancel) else {
            panic!("invalid present path accepted");
        };
        if matches!(name, "missing-secret-canary" | "dangling") {
            assert_eq!(
                error,
                PresentPathError::Endpoint(KernelTargetError::SourceMissing)
            );
        }
        let mut cause: Option<&dyn Error> = Some(&error);
        while let Some(error) = cause {
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains("secret-canary"));
                assert!(!text.contains(path.to_str().unwrap()));
            }
            cause = error.source();
        }
    }
}

#[test]
fn present_path_cancellation_and_expiration_preempt_initial_and_closing_queries() {
    let scratch = Scratch::created("present-stopped");
    program(&scratch.join("program"));
    let path = scratch.join("program");
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        PresentPath::open(literal(&path), &kernel, Instant::now(), &cancel),
        Err(PresentPathError::Endpoint(KernelTargetError::TimedOut))
    ));
    assert!(matches!(
        PresentPath::open_with(literal(&path), &kernel, deadline(), &cancel, || cancel
            .cancel()),
        Err(PresentPathError::Endpoint(KernelTargetError::Cancelled))
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        PresentPath::open(literal(&path), &kernel, deadline(), &cancel),
        Err(PresentPathError::Endpoint(KernelTargetError::Cancelled))
    ));
}

#[test]
fn present_path_walk_checks_endpoint_and_stop_conditions_independently() {
    let scratch = Scratch::created("present-walk-boundaries");
    program(&scratch.join("first"));
    program(&scratch.join("second"));
    fs::create_dir(scratch.join("dir")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let endpoint =
        KernelTarget::open(&scratch.join("first"), &kernel, deadline(), &cancel).unwrap();
    let root = NativeDirectory::open(Path::new("/")).unwrap();
    let mut collector = Collector {
        current: Arc::clone(&root),
        root,
        directories: Vec::new(),
        links: Vec::new(),
    };
    assert!(matches!(
        collector.walk(
            literal(&scratch.join("second")),
            &kernel,
            &endpoint,
            deadline(),
            &cancel
        ),
        Err(PresentPathError::Endpoint(KernelTargetError::Changed))
    ));
    for name in ["dir", "first/child"] {
        assert!(matches!(
            collector.walk(
                literal(&scratch.join(name)),
                &kernel,
                &endpoint,
                deadline(),
                &cancel
            ),
            Err(PresentPathError::WrongKind)
        ));
    }
    collector.root = NativeDirectory::open(&scratch.join("dir")).unwrap();
    fs::rename(scratch.join("dir"), scratch.join("moved")).unwrap();
    assert!(matches!(
        collector.walk(
            literal(&scratch.join("first")),
            &kernel,
            &endpoint,
            Instant::now(),
            &cancel
        ),
        Err(PresentPathError::Entry(EntryError::TimedOut))
    ));
    cancel.cancel();
    assert!(matches!(
        collector.walk(
            literal(&scratch.join("first")),
            &kernel,
            &endpoint,
            deadline(),
            &cancel
        ),
        Err(PresentPathError::Entry(EntryError::Cancelled))
    ));
}
