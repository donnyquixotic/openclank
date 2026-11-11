use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::filesystem::identity::name_profile::NameProfileError;
use crate::fixture::Scratch;
use oclank_core::tools::{Prepared, ReadCall, ReadTool, Stopped};

/// A repository with `files` in its worktree, and its read tools, or `None`
/// where this host's filesystem is outside the native profile.
pub(super) fn repository(files: &[(&str, &[u8])]) -> Option<(Scratch, RepositoryReads)> {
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
    crate::filesystem::create_data_directory(&scratch.join("data")).unwrap();
    let discovery = RepositoryDiscovery::within_fixture(&work, &scratch).unwrap();
    let worktree = discovery.worktree().recorded_path().to_owned();
    match observe(&discovery, &scratch.join("data")) {
        Ok(reach) => {
            let reads = RepositoryReads::new(reach, worktree);
            Some((scratch, reads))
        }
        Err(ReadsUnavailable::Context(ContextError::Name(NameProfileError::Unsupported)))
            if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() =>
        {
            None
        }
        Err(error) => panic!("{error}"),
    }
}

pub(super) fn stop() -> Stop {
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

/// The whole result of reading `path`, guidance included.
fn read_whole(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    reads
        .read(&args(path, 1, 2000), &stop())
        .map_err(|error| error.to_string())
}

/// As [`read_whole`], without the notices of absent guidance sources that
/// these fixtures, which have none, always produce.
fn read(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    read_whole(reads, path).map(|text| without_absences(&text))
}

pub(super) fn without_absences(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| !line.starts_with("Guidance source absent: "))
        .collect()
}

fn prepared_excluded(reads: &RepositoryReads, path: &str) -> bool {
    matches!(
        reads.prepare(
            &ReadCall::Read(args(path, 1, 2000)),
            &reads.exclusions,
            &stop()
        ),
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
        without_absences(
            &reads
                .read(&args(absolute.to_str().unwrap(), 2, 1), &stop())
                .unwrap()
        ),
        "     2\tfn two() {}\n"
    );
    assert!(!prepared_excluded(&reads, "src/lib.rs"));
    assert!(ReadTool::ALL.into_iter().all(|tool| reads.implements(tool)));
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
fn links_leaving_the_worktree_directories_and_paths_outside_are_not_read() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::write(scratch.join("outside.txt"), b"outside").unwrap();
    symlink(scratch.join("outside.txt"), work.join("link.txt")).unwrap();
    symlink(scratch.join("work/src"), work.join("linked-dir")).unwrap();
    assert_eq!(read(&reads, "link.txt").unwrap_err(), resolve::LEAVES);
    assert_eq!(
        read(&reads, "linked-dir/lib.rs").unwrap(),
        "Resolved src/lib.rs through a link.\n     1\tx\n",
        "a link inside the worktree is followed"
    );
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
    crate::filesystem::create_data_directory(&scratch.join("data")).unwrap();
    let selection = Selection::Repository(discovery);
    let opened = open(&selection, &scratch.join("data"));
    // Where this host's filesystem is outside the native profile, the
    // session is still bound, without file tools.
    let Selection::Repository(discovery) = &selection else {
        unreachable!()
    };
    let supported = observe(discovery, &scratch.join("data")).is_ok();
    assert_eq!(opened.reads.is_some(), supported);
    assert_eq!(opened.writes.is_some(), supported);
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_some() {
        assert!(supported);
    }
    let binding = selection.binding().unwrap();
    let sources = binding.sources().unwrap();
    assert_eq!(sources.worktree, canonical.to_str().unwrap());
    assert_eq!(sources.repository, canonical.to_str().unwrap());
}

#[test]
fn launch_shares_read_observations_with_its_write_backend() {
    use oclank_core::permissions::{FileRestrictions, builtin_policy};
    use oclank_core::record::{PermissionMode, SandboxKind, SandboxState};
    use oclank_core::redact::Redactor;
    use oclank_core::tools::{Preparation, WriteTool};

    let Some((scratch, _reads)) = repository(&[("file.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    let discovery = RepositoryDiscovery::within_fixture(&work, &scratch).unwrap();
    crate::filesystem::create_data_directory(&scratch.join("data")).unwrap();
    let selection = Selection::Repository(discovery);
    let opened = open(&selection, &scratch.join("data"));
    let reads = opened.reads.unwrap();
    let writes = opened.writes.unwrap();
    assert!(
        WriteTool::ALL
            .into_iter()
            .all(|tool| writes.implements(tool))
    );
    let call = WriteTool::Edit
        .validate(
            serde_json::json!({"path": "file.txt", "old_string": "before", "new_string": "after"})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let restrictions = FileRestrictions::new(
        Arc::new(builtin_policy(
            PermissionMode::AutoEdit,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        )),
        Arc::new(Redactor::new()),
    );
    assert!(matches!(
        writes.prepare(&call, &restrictions, &stop()).preparation,
        Preparation::Failed(_)
    ));
    let Prepared::Ready(read) = reads.prepare(
        &ReadCall::Read(args("file.txt", 1, 1)),
        &SecretExclusions::default(),
        &stop(),
    ) else {
        panic!("the file must be readable");
    };
    read.run(&stop()).unwrap();
    let Preparation::Ready(mut change) = writes.prepare(&call, &restrictions, &stop()).preparation
    else {
        panic!("the read must supply the edit's observation");
    };
    let _lock = writes.lock(&stop()).unwrap();
    assert_eq!(change.revalidate(&stop()).unwrap().unwrap(), b"before\n");
    change.install(&stop()).unwrap();
    assert_eq!(fs::read(work.join("file.txt")).unwrap(), b"after\n");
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
    fs::write(scratch.join("outside.txt"), b"outside").unwrap();
    symlink(scratch.join("outside.txt"), work.join("swap.txt")).unwrap();
    let Prepared::Ready(prepared) = reads.prepare(
        &ReadCall::Read(args("swap.txt", 1, 10)),
        &reads.exclusions,
        &stop(),
    ) else {
        panic!("a link leaving the worktree is refused, not excluded");
    };
    // The link becomes a regular file before the read runs.
    fs::remove_file(work.join("swap.txt")).unwrap();
    fs::write(work.join("swap.txt"), b"replaced").unwrap();
    let failure = prepared.run(&stop()).unwrap_err().to_string();
    assert_eq!(failure, resolve::LEAVES);
}

#[test]
fn a_turn_starts_from_the_root_guidance_and_reads_attach_what_changed() {
    let Some((scratch, reads)) = repository(&[
        ("AGENTS.md", b"Root rules."),
        ("src/AGENTS.md", b"Source rules.\n"),
        ("src/lib.rs", b"fn one() {}\n"),
        ("docs/guide.md", b"Guide\n"),
    ]) else {
        return;
    };
    let work = scratch.join("work");
    assert_eq!(
        reads.turn_guidance(&reads.exclusions, &stop()).unwrap(),
        "Repository guidance from AGENTS.md (applies to the whole repository):\nRoot rules.\n\n"
    );
    assert_eq!(
        read_whole(&reads, "src/lib.rs").unwrap(),
        "Repository guidance from src/AGENTS.md (applies to src/):\nSource rules.\n\n     1\tfn one() {}\n"
    );
    assert_eq!(
        read_whole(&reads, "src/lib.rs").unwrap(),
        "     1\tfn one() {}\n"
    );
    assert_eq!(
        read_whole(&reads, "docs/guide.md").unwrap(),
        "Guidance source absent: docs/AGENTS.md; earlier text from this source no longer applies.\n     1\tGuide\n"
    );
    fs::write(work.join("src/AGENTS.md"), b"Changed rules.\n").unwrap();
    assert!(read_whole(&reads, "src/lib.rs").unwrap().starts_with(
        "Repository guidance from src/AGENTS.md (applies to src/):\nChanged rules.\n"
    ));
    fs::remove_file(work.join("src/AGENTS.md")).unwrap();
    assert!(read_whole(&reads, "src/lib.rs").unwrap().starts_with(
        "Guidance source absent: src/AGENTS.md; earlier text from this source no longer applies.\n"
    ));
    // A new turn forgets what earlier turns were given.
    fs::remove_file(work.join("AGENTS.md")).unwrap();
    assert_eq!(
        reads.turn_guidance(&reads.exclusions, &stop()).unwrap(),
        "Guidance source absent: AGENTS.md; earlier text from this source no longer applies.\n"
    );
    assert!(
        read_whole(&reads, "src/lib.rs")
            .unwrap()
            .starts_with("Guidance source absent: src/AGENTS.md")
    );
}

#[test]
fn guidance_that_cannot_be_read_whole_stops_the_operation() {
    let big = vec![b'a'; 32 * 1024 + 1];
    let Some((scratch, reads)) = repository(&[
        ("big/AGENTS.md", &big),
        ("big/file.rs", b"x"),
        ("bin/AGENTS.md", b"\xff"),
        ("bin/file.rs", b"x"),
        ("real.md", b"Linked rules."),
        ("linked/file.rs", b"x"),
        ("leaving/file.rs", b"x"),
    ]) else {
        return;
    };
    let work = scratch.join("work");
    symlink(work.join("real.md"), work.join("linked/AGENTS.md")).unwrap();
    fs::write(scratch.join("outside.md"), b"Outside rules.").unwrap();
    symlink("../../outside.md", work.join("leaving/AGENTS.md")).unwrap();
    let error = read_whole(&reads, "big/file.rs").unwrap_err();
    assert!(error.contains("larger than 32 KiB"), "{error}");
    assert!(
        read_whole(&reads, "bin/file.rs")
            .unwrap_err()
            .contains("not UTF-8")
    );
    // A linked source is followed inside the worktree and keeps the scope
    // of the directory that names it; one leaving it is omitted.
    assert!(read_whole(&reads, "linked/file.rs").unwrap().contains(
        "Repository guidance from linked/AGENTS.md (applies to linked/):\nLinked rules.\n"
    ));
    let leaving = read_whole(&reads, "leaving/file.rs").unwrap();
    assert!(!leaving.contains("Outside rules"), "{leaving}");
    // A file whose guidance failed releases nothing, and nothing was supplied.
    fs::remove_file(work.join("big/AGENTS.md")).unwrap();
    assert!(
        read_whole(&reads, "big/file.rs")
            .unwrap()
            .starts_with("Guidance source absent: big/AGENTS.md")
    );

    let Some((scratch, reads)) = repository(&[("AGENTS.md", &big)]) else {
        return;
    };
    assert!(
        reads
            .turn_guidance(&reads.exclusions, &stop())
            .unwrap_err()
            .to_string()
            .contains("larger than 32 KiB")
    );
    drop(scratch);
}

#[test]
fn excluded_guidance_is_omitted_without_being_read() {
    // Not UTF-8, so acquiring either source would stop the operation.
    let Some((_scratch, mut reads)) = repository(&[
        ("AGENTS.md", b"\xff"),
        ("src/AGENTS.md", b"\xff"),
        ("src/lib.rs", b"x\n"),
    ]) else {
        return;
    };
    reads.exclusions = SecretExclusions::new([
        "AGENTS.md".parse().unwrap(),
        "src/AGENTS.md".parse().unwrap(),
    ]);
    assert_eq!(
        reads.turn_guidance(&reads.exclusions, &stop()).unwrap(),
        "1 guidance source(s) omitted.\n"
    );
    assert_eq!(
        read_whole(&reads, "src/lib.rs").unwrap(),
        "2 guidance source(s) omitted.\n     1\tx\n"
    );
}

mod data;
mod exclusions;
mod startup;
