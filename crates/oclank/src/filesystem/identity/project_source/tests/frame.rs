use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn present(scratch: &Scratch, bytes: &[u8]) -> Result<ProjectSource, ProjectSourceError> {
    let worktree = root(scratch)?;
    payload(scratch, bytes)?;
    ProjectSource::open(&worktree)
}

fn census(source: &mut ProjectSource) -> Result<usize, ProjectSourceError> {
    let queries = Cell::new(0);
    source.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| {
            queries.set(queries.get() + 1);
        },
    ))?;
    Ok(queries.get())
}

#[test]
fn project_frame_counts_original_parent_union_and_complete_bounded_byte_queries() {
    for depth in [0, 4, 12] {
        let scratch = Scratch::created("project-frame-count");
        let mut worktree = root(&scratch).unwrap();
        for _ in 0..depth {
            fs::create_dir(Path::new(worktree.recorded_path()).join("d")).unwrap();
            worktree = worktree.open_child(OsStr::new("d")).unwrap();
        }
        let path = Path::new(worktree.recorded_path()).join(".oclank");
        fs::create_dir(&path).unwrap();
        for length in [0_usize, 1, 8193, MAX_SOURCE_BYTES] {
            let bytes = vec![0xff; length];
            fs::write(path.join("config.toml"), &bytes).unwrap();
            let mut source = ProjectSource::open(&worktree).unwrap();
            let Observation::Present { parent, .. } = &source.0 else {
                panic!("present")
            };
            let mut n = 0;
            let mut next = Some(parent.as_ref());
            while let Some(node) = next {
                n += 1;
                next = node.original_anchor();
            }
            assert_eq!(n, depth + 2);
            for _ in 0..2 {
                let count = OpenCountScope::start().unwrap();
                assert_eq!(
                    census(&mut source).unwrap(),
                    2 * native_queries() * n + 10 + length.div_ceil(8192)
                );
                let count = count.finish_counts().unwrap();
                assert_eq!(
                    count.directories,
                    u64::try_from(2 * native_opens() * n).unwrap()
                );
                assert_eq!(count.entries, 2);
                assert_eq!(source.bytes(), Some(bytes.as_slice()));
                let count = OpenCountScope::start().unwrap();
                source.recheck().unwrap();
                let count = count.finish_counts().unwrap();
                assert_eq!(
                    count.directories,
                    u64::try_from(2 * native_opens() * n).unwrap()
                );
                assert_eq!(count.entries, 2);
            }
        }
    }
}

#[test]
fn project_frame_compares_every_byte_and_exact_length_without_adopting_changes() {
    for change in ["first", "last", "shorter", "longer", "oversized"] {
        let scratch = Scratch::created("project-frame-bytes");
        let original = vec![b'a'; 8193];
        let mut source = present(&scratch, &original).unwrap();
        let path = scratch.join("worktree/.oclank/config.toml");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut changed = original.clone();
        match change {
            "first" => changed[0] = b'b',
            "last" => changed[8192] = b'b',
            "shorter" => {
                changed.pop();
            }
            "longer" => changed.push(b'a'),
            _ => changed.resize(MAX_SOURCE_BYTES + 1, b'a'),
        }
        fs::write(&path, changed).unwrap();
        File::open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        let error = source.recheck().unwrap_err();
        if change == "oversized" {
            assert!(matches!(error, ProjectSourceError::TooLarge));
        } else {
            assert!(matches!(error, ProjectSourceError::Changed));
        }
        assert_eq!(source.bytes(), Some(original.as_slice()));
    }
}

#[test]
fn project_frame_controls_every_actual_query_for_present_and_both_absent_components() {
    for kind in ["present", "missing-directory", "missing-file"] {
        let scratch = Scratch::created("project-frame-controls");
        let worktree = root(&scratch).unwrap();
        match kind {
            "present" => payload(&scratch, &vec![b'a'; 8193]).unwrap(),
            "missing-file" => fs::create_dir(scratch.join("worktree/.oclank")).unwrap(),
            _ => (),
        }
        let mut source = ProjectSource::open(&worktree).unwrap();
        let total = census(&mut source).unwrap();
        assert_eq!(
            total,
            match kind {
                "present" => 4 * native_queries() + 12,
                "missing-file" => 4 * native_queries() + 1,
                _ => 2 * native_queries() + 1,
            }
        );
        for stop in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let error = source
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &cancel,
                    &|| {
                        queries.set(queries.get() + 1);
                        if queries.get() == stop {
                            cancel.cancel();
                        }
                    },
                ))
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    ProjectSourceError::Identity(IdentityError::Verification(
                        VerificationError::Cancelled
                    ))
                ),
                "{kind} {stop}: {error}"
            );
            assert_eq!(queries.get(), stop);
        }
        let cancel = CancellationToken::new();
        cancel.cancel();
        let count = OpenCountScope::start().unwrap();
        assert!(
            source
                .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
                .is_err()
        );
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
}

#[test]
fn project_frame_closes_original_named_file_and_parent_before_byte_mismatch_result() {
    for kind in ["name", "parent", "alias"] {
        let scratch = Scratch::created("project-frame-closing");
        let mut source = present(&scratch, &vec![b'a'; 8193]).unwrap();
        let queries = Cell::new(0);
        let fired = Cell::new(false);
        let result = source.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 2 * native_queries() + 8 {
                    mutate(&scratch, kind).unwrap();
                    fired.set(true);
                }
            },
        ));
        assert!(fired.get());
        assert!(result.is_err(), "{kind}");
    }
    let scratch = Scratch::created("project-frame-mismatch-closing");
    let mut source = present(&scratch, &vec![b'a'; 8193]).unwrap();
    fs::write(
        scratch.join("worktree/.oclank/config.toml"),
        vec![b'b'; 8193],
    )
    .unwrap();
    let queries = Cell::new(0);
    let error = source
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 2 * native_queries() + 8 {
                    mutate(&scratch, "alias").unwrap();
                }
            },
        ))
        .unwrap_err();
    assert!(matches!(error, ProjectSourceError::Identity(_)));
}

#[test]
fn project_frame_missing_results_observe_immediate_controls_and_original_parent_closing() {
    for directory in [false, true] {
        let scratch = Scratch::created("project-frame-absence-controls");
        let worktree = root(&scratch).unwrap();
        if directory {
            fs::create_dir(scratch.join("worktree/.oclank")).unwrap();
        }
        let mut source = ProjectSource::open(&worktree).unwrap();
        let total = census(&mut source).unwrap();
        let lookup = (total - 1) / 2 + 1;
        let queries = Cell::new(0);
        let result = source.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == lookup {
                    mutate(&scratch, "alias").unwrap();
                }
            },
        ));
        assert!(matches!(result, Err(ProjectSourceError::Identity(_))));
        assert_eq!(source.bytes(), None);
    }
    let scratch = Scratch::created("project-frame-appearance-controls");
    let worktree = root(&scratch).unwrap();
    let mut source = ProjectSource::open(&worktree).unwrap();
    payload(&scratch, b"new").unwrap();
    assert!(matches!(
        source.recheck_controlled(VerificationControl::unbounded()),
        Err(ProjectSourceError::Changed)
    ));
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let error = source
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == native_queries() + 1 {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    assert!(matches!(
        error,
        ProjectSourceError::Identity(IdentityError::Verification(VerificationError::Cancelled))
    ));
    assert_eq!(queries.get(), native_queries() + 1);
}

#[test]
fn project_frame_preserves_native_read_error_before_later_cancellation() {
    let scratch = Scratch::created("project-frame-native-error");
    let mut source = present(&scratch, b"a").unwrap();
    let Observation::Present { file, .. } = &mut source.0 else {
        panic!("present")
    };
    *file = fs::OpenOptions::new()
        .write(true)
        .open(scratch.join("worktree/.oclank/config.toml"))
        .unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let error = source
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 2 * native_queries() + 6 {
                    cancel.cancel();
                }
            },
        ))
        .unwrap_err();
    assert!(
        matches!(error, ProjectSourceError::Io(error) if error.raw_os_error()==Some(libc::EBADF))
    );
    assert_eq!(queries.get(), 2 * native_queries() + 6);
}

#[test]
fn project_frame_keeps_original_deadlines_through_actual_lookup_and_final_byte_closing() {
    for present_source in [false, true] {
        let scratch = Scratch::created("project-frame-deadline");
        let worktree = root(&scratch).unwrap();
        if present_source {
            payload(&scratch, b"a").unwrap();
        }
        let mut source = ProjectSource::open(&worktree).unwrap();
        let stop = if present_source {
            census(&mut source).unwrap()
        } else {
            native_queries() + 1
        };
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let error = source
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            ProjectSourceError::Identity(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn project_frame_named_reopen_is_readonly_nofollow_nonblocking_and_close_on_exec() {
    use std::os::fd::AsRawFd as _;
    let scratch = Scratch::created("project-frame-open-flags");
    let mut source = present(&scratch, b"a").unwrap();
    let Observation::Present { file, .. } = &source.0 else {
        panic!("present")
    };
    let original = file.as_raw_fd().to_string();
    let path = fs::canonicalize(scratch.join("worktree/.oclank/config.toml")).unwrap();
    let queries = Cell::new(0);
    let inspected = Cell::new(false);
    source
        .recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() != 2 * native_queries() + 1 {
                    return;
                }
                let mut candidates = 0;
                for entry in fs::read_dir("/proc/self/fd").unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_name() == OsStr::new(&original) {
                        continue;
                    }
                    let target = match fs::read_link(entry.path()) {
                        Ok(target) => target,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => panic!("descriptor inspection failed: {error}"),
                    };
                    if target != path {
                        continue;
                    }
                    let info =
                        fs::read_to_string(Path::new("/proc/self/fdinfo").join(entry.file_name()))
                            .unwrap();
                    let flags = info
                        .lines()
                        .find_map(|line| line.strip_prefix("flags:\t"))
                        .unwrap();
                    let flags = i32::from_str_radix(flags, 8).unwrap();
                    assert_eq!(flags & libc::O_ACCMODE, libc::O_RDONLY);
                    for flag in [libc::O_NOFOLLOW, libc::O_NONBLOCK, libc::O_CLOEXEC] {
                        assert_eq!(flags & flag, flag);
                    }
                    assert_eq!(flags & libc::O_TRUNC, 0);
                    candidates += 1;
                }
                assert_eq!(candidates, 1);
                inspected.set(true);
            },
        ))
        .unwrap();
    assert!(inspected.get());
}

#[test]
fn project_frame_preserves_named_open_kind_failure_as_io() {
    let scratch = Scratch::created("project-frame-named-kind");
    let mut source = present(&scratch, b"a").unwrap();
    let path = scratch.join("worktree/.oclank/config.toml");
    fs::rename(&path, path.with_file_name("old")).unwrap();
    fs::create_dir(path).unwrap();
    assert!(
        matches!(source.recheck(), Err(ProjectSourceError::Io(error)) if error.kind()==io::ErrorKind::InvalidInput)
    );
}
