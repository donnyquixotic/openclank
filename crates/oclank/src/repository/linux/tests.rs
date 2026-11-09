use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::filesystem::identity::name_profile::NameProfileError;
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::protection::ProtectionError;
use crate::fixture::Scratch;

/// A repository with `files` in its worktree, and its read tools, or `None`
/// where this host's filesystem is outside the native profile.
fn repository(files: &[(&str, &[u8])]) -> Option<(Scratch, RepositoryReads)> {
    let scratch = Scratch::created("repository-reads");
    let work = scratch.join("work");
    fs::create_dir_all(work.join(".git/objects")).unwrap();
    fs::write(work.join(".git/HEAD"), b"head").unwrap();
    fs::write(work.join(".git/config"), b"not evaluated").unwrap();
    for (path, bytes) in files {
        let path = work.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let discovery = RepositoryDiscovery::within_fixture(&work, &scratch).unwrap();
    let worktree = discovery.worktree().recorded_path().to_owned();
    match observe(&discovery, &scratch.join("data")) {
        Ok(reach) => Some((scratch, RepositoryReads::new(reach, worktree))),
        Err(
            ReadsUnavailable::Lock(BindingLockError::Directory(PrivateError::Protection(
                ProtectionError::UnsupportedProtection,
            )))
            | ReadsUnavailable::Context(ContextError::Name(NameProfileError::Unsupported)),
        ) if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(10),
    )
}

fn args(path: &str, offset: u32, limit: u32) -> ReadArgs {
    let call = ReadTool::Read
        .validate(
            serde_json::json!({"path": path, "offset": offset, "limit": limit})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    match call {
        ReadCall::Read(args) => args,
        other => panic!("{other:?}"),
    }
}

fn read(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    reads
        .read(&args(path, 1, 2000), &stop())
        .map_err(|error| error.to_string())
}

fn prepared_excluded(reads: &RepositoryReads, path: &str) -> bool {
    matches!(
        reads.prepare(&ReadCall::Read(args(path, 1, 2000)), &stop()),
        Prepared::Excluded
    )
}

#[test]
fn a_read_numbers_the_requested_lines_of_a_worktree_file() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"fn one() {}\nfn two() {}\n")])
    else {
        return;
    };
    assert_eq!(
        read(&reads, "src/lib.rs").unwrap(),
        "     1\tfn one() {}\n     2\tfn two() {}\n"
    );
    let absolute = scratch.join("work/src/lib.rs");
    assert_eq!(
        reads
            .read(&args(absolute.to_str().unwrap(), 2, 1), &stop())
            .unwrap(),
        "     2\tfn two() {}\n"
    );
    assert!(!prepared_excluded(&reads, "src/lib.rs"));
    assert!(
        !reads.implements(ReadTool::Read),
        "not offered before guidance"
    );
}

#[test]
fn a_missing_path_is_reported_as_absent_and_an_excluded_one_is_not() {
    let Some((_scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    assert_eq!(
        read(&reads, "src/nope.rs").unwrap(),
        "The file src/nope.rs does not exist."
    );
    assert_eq!(
        read(&reads, "gone/deeper/file.rs").unwrap(),
        "The file gone/deeper/file.rs does not exist."
    );
    for excluded in [".env", "src/.env", "nested/.env"] {
        assert!(prepared_excluded(&reads, excluded), "{excluded}");
        assert_eq!(read(&reads, excluded).unwrap_err(), EXCLUDED, "{excluded}");
    }
}

#[test]
fn exclusions_hold_for_present_files_and_configured_patterns() {
    let Some((_scratch, mut reads)) =
        repository(&[(".env", b"KEY=1"), ("private/data.txt", b"secret")])
    else {
        return;
    };
    assert!(prepared_excluded(&reads, ".env"));
    assert_eq!(read(&reads, ".env").unwrap_err(), EXCLUDED);
    assert!(read(&reads, "private/data.txt").is_ok());
    reads.exclusions = SecretExclusions::new(["private/**".parse().unwrap()]);
    for path in [
        "private/data.txt",
        "private/../private/data.txt",
        "./private//data.txt",
    ] {
        assert!(prepared_excluded(&reads, path), "{path}");
        assert_eq!(read(&reads, path).unwrap_err(), EXCLUDED, "{path}");
    }
}

#[test]
fn links_directories_and_paths_outside_are_not_read() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::write(scratch.join("outside.txt"), b"outside").unwrap();
    symlink(scratch.join("outside.txt"), work.join("link.txt")).unwrap();
    symlink(scratch.join("work/src"), work.join("linked-dir")).unwrap();
    assert!(
        read(&reads, "link.txt")
            .unwrap_err()
            .contains("not a regular file")
    );
    assert!(read(&reads, "linked-dir/lib.rs").is_err());
    assert!(
        read(&reads, "src")
            .unwrap_err()
            .contains("not a regular file")
    );
    assert!(read(&reads, ".").unwrap_err().contains("repository root"));
    assert!(
        read(&reads, "../outside.txt")
            .unwrap_err()
            .contains("outside")
    );
    assert!(
        read(&reads, scratch.join("outside.txt").to_str().unwrap())
            .unwrap_err()
            .contains("outside")
    );
    assert!(
        read(&reads, "src/lib.rs/x")
            .unwrap_err()
            .contains("not a directory")
    );
}

#[test]
fn oversized_binary_and_stopped_reads_release_nothing() {
    let big = vec![b'a'; MAX_FILE_BYTES + 1];
    let Some((_scratch, reads)) = repository(&[("big.txt", &big), ("bin", b"\xff\xfe\x00")]) else {
        return;
    };
    assert!(
        read(&reads, "big.txt")
            .unwrap_err()
            .contains("larger than 8 MiB")
    );
    assert!(read(&reads, "bin").unwrap_err().contains("not UTF-8"));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = reads.read(
        &args("bin", 1, 1),
        &Stop::new(cancel, Instant::now() + Duration::from_secs(10)),
    );
    assert!(
        matches!(stopped, Err(ReadFailure::Stopped(Stopped::Cancelled))),
        "{stopped:?}"
    );
    let late = reads.read(
        &args("bin", 1, 1),
        &Stop::new(CancellationToken::new(), Instant::now()),
    );
    assert!(
        matches!(late, Err(ReadFailure::Stopped(Stopped::TimedOut))),
        "{late:?}"
    );
}

#[test]
fn launch_binds_the_worktree_root_from_a_subdirectory() {
    let scratch = Scratch::created("repository-open");
    let work = scratch.join("work");
    fs::create_dir_all(work.join(".git/objects")).unwrap();
    fs::write(work.join(".git/HEAD"), b"head").unwrap();
    fs::write(work.join(".git/config"), b"not evaluated").unwrap();
    fs::create_dir_all(work.join("src/deep")).unwrap();
    let canonical = fs::canonicalize(&work).unwrap();
    let discovery = RepositoryDiscovery::within_fixture(&work.join("src/deep"), &scratch).unwrap();
    let opened = opened(&discovery, &scratch.join("data"));
    // Where this host's filesystem is outside the native profile, the
    // session is still bound, without read tools.
    let supported = observe(&discovery, &scratch.join("data")).is_ok();
    assert_eq!(opened.reads.is_some(), supported);
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_some() {
        assert!(supported);
    }
    assert_eq!(opened.worktree, canonical.to_str().unwrap());
    assert_eq!(opened.repository, canonical.to_str().unwrap());
}

#[test]
fn native_stops_keep_their_kind() {
    assert!(matches!(
        context_failure(ContextError::Kernel(ProcfsError::Cancelled)),
        ReadFailure::Stopped(Stopped::Cancelled)
    ));
    assert!(matches!(
        context_failure(ContextError::Kernel(ProcfsError::TimedOut)),
        ReadFailure::Stopped(Stopped::TimedOut)
    ));
    assert!(matches!(
        context_failure(ContextError::TimedOut),
        ReadFailure::Stopped(Stopped::TimedOut)
    ));
}

#[test]
fn a_failure_found_while_preparing_is_what_the_read_reports() {
    let Some((scratch, reads)) = repository(&[("target.txt", b"x")]) else {
        return;
    };
    let work = scratch.join("work");
    symlink(work.join("target.txt"), work.join("swap.txt")).unwrap();
    let Prepared::Ready(prepared) =
        reads.prepare(&ReadCall::Read(args("swap.txt", 1, 10)), &stop())
    else {
        panic!("a link is refused, not excluded");
    };
    // The link becomes a regular file before the read runs.
    fs::remove_file(work.join("swap.txt")).unwrap();
    fs::write(work.join("swap.txt"), b"replaced").unwrap();
    let failure = prepared.run(&stop()).unwrap_err().to_string();
    assert!(failure.contains("not a regular file"), "{failure}");
}
