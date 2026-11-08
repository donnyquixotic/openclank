use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::OutsideError;
use std::collections::HashSet;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn private_namespace(
    base: &super::super::super::OutsideDirectory,
) -> Result<Option<Arc<PrivateDirectory>>, PrivateFileError> {
    let parent = namespace(base)?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            parent.is_some(),
            "file frame tests require the native private profile"
        );
    }
    Ok(parent)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn census(file: &PrivateFile) -> Result<usize, PrivateFileError> {
    let queries = Cell::new(0);
    file.parent.verify_file(
        file,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            queries.set(queries.get() + 1);
        }),
    )?;
    Ok(queries.get())
}

#[test]
fn file_frame_reuses_the_complete_original_chain_at_two_fresh_checks() {
    for depth in [1, 4, 10] {
        let scratch = Scratch::created("file-frame-count");
        let base = outside_base(&scratch).unwrap();
        let Some(mut parent) = private_namespace(&base).unwrap() else {
            return;
        };
        for _ in 1..depth {
            parent = parent.create_private_child(OsStr::new("d")).unwrap();
        }
        let file = fixture_file(&parent, OsStr::new("file")).unwrap();
        let mut nodes = HashSet::new();
        for root in [
            &base.repository.native,
            &base.worktree.native,
            &parent.outside().native,
        ] {
            let mut next = Some(root.as_ref());
            while let Some(directory) = next {
                nodes.insert(std::ptr::from_ref(directory));
                next = directory.original_anchor();
            }
        }
        assert_eq!(nodes.len(), depth + 3);
        for _ in 0..2 {
            let scope = OpenCountScope::start().unwrap();
            assert_eq!(
                census(&file).unwrap(),
                2 * native_queries() * nodes.len() + 4 * depth + 7
            );
            let counts = scope.finish_counts().unwrap();
            assert_eq!(
                counts.directories,
                2 * u64::try_from(native_opens() * nodes.len()).unwrap()
            );
            assert_eq!(counts.entries, 1);
            assert_eq!(
                counts.directory_upper_bound(),
                2 * u64::try_from(native_opens() * nodes.len()).unwrap() + 1
            );
        }
        let scope = OpenCountScope::start().unwrap();
        file.recheck_with(open_regular).unwrap();
        assert_eq!(
            scope.finish().unwrap(),
            6 * u64::try_from(native_opens() * nodes.len()).unwrap()
        );
        assert_eq!(file.file().stream_position().unwrap(), 0);
    }
}

#[test]
fn file_frame_cancels_every_actual_query_and_preempts_without_io() {
    let scratch = Scratch::created("file-frame-controls");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = private_namespace(&base).unwrap() else {
        return;
    };
    let file = fixture_file(&parent, OsStr::new("file")).unwrap();
    for stop in 1..=census(&file).unwrap() {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let result = parent.verify_file(
            &file,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        );
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let scope = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        parent
            .verify_file(&file, VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        parent
            .verify_file(
                &file,
                VerificationControl::bounded(Instant::now(), &CancellationToken::new())
            )
            .is_err()
    );
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn file_frame_keeps_the_exact_owner_and_original_file_object() {
    let scratch = Scratch::created("file-frame-originals");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = private_namespace(&base).unwrap() else {
        return;
    };
    let file = fixture_file(&parent, OsStr::new("file")).unwrap();
    let other =
        PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture()).unwrap();
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        other.verify_file(&file, VerificationControl::unbounded()),
        Err(PrivateFileError::Changed)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
    let path = parent.outside().canonical_path().join("file");
    fs::write(&path, b"same").unwrap();
    fs::rename(&path, parent.outside().canonical_path().join("retired")).unwrap();
    let replacement = fixture_file(&parent, OsStr::new("file")).unwrap();
    fs::write(&path, b"same").unwrap();
    assert!(matches!(file.recheck(), Err(PrivateFileError::Changed)));
    replacement.recheck().unwrap();
}

#[test]
fn file_frame_closes_original_namespace_roots_and_private_profiles() {
    for changed in [
        "data-alias",
        "repository-alias",
        "worktree-alias",
        "parent",
        "mode",
        "links",
        "name",
    ] {
        let scratch = Scratch::created("file-frame-closing");
        let base = outside_base(&scratch).unwrap();
        let Some(parent) = private_namespace(&base).unwrap() else {
            return;
        };
        let file = fixture_file(&parent, OsStr::new("file")).unwrap();
        let queries = Cell::new(0);
        let cut = 4 * native_queries() + 2;
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cut {
                match changed {
                    "parent" => fs::set_permissions(
                        parent.outside().canonical_path(),
                        fs::Permissions::from_mode(0o755),
                    )
                    .unwrap(),
                    "mode" => file
                        .file
                        .set_permissions(fs::Permissions::from_mode(0o644))
                        .unwrap(),
                    "links" => fs::hard_link(
                        parent.outside().canonical_path().join("file"),
                        scratch.join("alias"),
                    )
                    .unwrap(),
                    "name" => {
                        fs::rename(
                            parent.outside().canonical_path().join("file"),
                            parent.outside().canonical_path().join("retired"),
                        )
                        .unwrap();
                        let _new = fixture_file(&parent, OsStr::new("file")).unwrap();
                    }
                    alias => {
                        fs::remove_file(scratch.join(alias)).unwrap();
                        fs::create_dir(scratch.join(alias)).unwrap();
                    }
                }
            }
        };
        assert!(
            parent
                .verify_file(
                    &file,
                    VerificationControl::with_query_hook(
                        deadline(),
                        &CancellationToken::new(),
                        &hook
                    )
                )
                .is_err(),
            "{changed}"
        );
        assert!(file.recheck().is_err(), "{changed}");
    }
}

#[test]
fn file_frame_preserves_first_and_final_deadlines_and_native_missing_before_cancel() {
    for final_query in [false, true] {
        let scratch = Scratch::created("file-frame-deadline");
        let base = outside_base(&scratch).unwrap();
        let Some(parent) = private_namespace(&base).unwrap() else {
            return;
        };
        let file = fixture_file(&parent, OsStr::new("file")).unwrap();
        let stop = if final_query {
            census(&file).unwrap()
        } else {
            1
        };
        let queries = Cell::new(0);
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        let result = parent.verify_file(
            &file,
            VerificationControl::with_query_hook(deadline, &CancellationToken::new(), &hook),
        );
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::TimedOut)
        );
        assert_eq!(queries.get(), stop);
    }
    let scratch = Scratch::created("file-frame-native-first");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = private_namespace(&base).unwrap() else {
        return;
    };
    let file = fixture_file(&parent, OsStr::new("file")).unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 * native_queries() + 2 {
            fs::remove_file(parent.outside().canonical_path().join("file")).unwrap();
        }
        if queries.get() == 4 * native_queries() + 3 {
            cancel.cancel();
        }
    };
    assert!(matches!(
        parent.verify_file(
            &file,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(PrivateFileError::Changed)
    ));
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 4 * native_queries() + 3);
}

const fn verification_failure(error: &PrivateFileError) -> Option<VerificationError> {
    match error {
        PrivateFileError::Identity(IdentityError::Verification(error))
        | PrivateFileError::Private(
            PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(error)))
            | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(error))),
        ) => Some(*error),
        _ => None,
    }
}

fn other_file_descriptors(file: &File) -> io::Result<u64> {
    let expected = file.metadata()?;
    let original = file.as_raw_fd().to_string();
    fs::read_dir("/proc/self/fd")?.try_fold(0, |count, entry| {
        let entry = entry?;
        if entry.file_name() == OsStr::new(&original) {
            return Ok(count);
        }
        let metadata = match fs::metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(count),
            Err(error) => return Err(error),
        };
        Ok(count + u64::from(metadata.dev() == expected.dev() && metadata.ino() == expected.ino()))
    })
}

#[test]
fn file_owner_drops_the_named_candidate_before_original_private_closing() {
    let scratch = Scratch::created("file-owner-closing");
    let base = outside_base(&scratch).unwrap();
    let Some(parent) = private_namespace(&base).unwrap() else {
        return;
    };
    let file = fixture_file(&parent, OsStr::new("file")).unwrap();
    let queries = Cell::new(0);
    let observed = Cell::new(false);
    let closed = Cell::new(false);
    assert_eq!(other_file_descriptors(&file.file).unwrap(), 0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 * native_queries() + 4 {
            assert_eq!(other_file_descriptors(&file.file).unwrap(), 1);
            observed.set(true);
        }
        if queries.get() == 4 * native_queries() + 10 {
            assert_eq!(other_file_descriptors(&file.file).unwrap(), 0);
            closed.set(true);
        }
    };
    parent
        .verify_file(
            &file,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &hook),
        )
        .unwrap();
    assert!(observed.get() && closed.get());
    assert_eq!(other_file_descriptors(&file.file).unwrap(), 0);
}
