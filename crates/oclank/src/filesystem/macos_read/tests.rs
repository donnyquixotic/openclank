use super::*;
use crate::fixture::Scratch;
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
}

fn fifo(path: &Path) {
    nix::unistd::mkfifo(
        path,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
}

fn call(path: &str) -> ReadCall {
    ReadTool::Read
        .validate(&serde_json::from_value(json!({"path":path})).unwrap())
        .unwrap()
}

fn prepared(
    backend: &dyn ReadBackend,
    path: &str,
    exclusions: &SecretExclusions,
) -> Box<dyn PreparedRead> {
    match backend.prepare(&call(path), exclusions, &stop()) {
        Prepared::Ready(prepared) => prepared,
        Prepared::Excluded => panic!("nonexcluded read expected"),
    }
}

fn read(backend: &dyn ReadBackend, path: &str) -> Result<String, ReadFailure> {
    prepared(backend, path, &SecretExclusions::default()).run(&stop())
}

fn failed(result: &Result<String, ReadFailure>, expected: &str) {
    assert!(
        matches!(result,Err(ReadFailure::Failed(message)) if message.contains(expected)),
        "{result:?}"
    );
}

#[test]
fn native_read_uses_existing_backend_and_bounded_text_contracts_without_offering() {
    let root = Scratch::created("macos-read-contract");
    fs::write(root.join("file"), b"first\nsecond\n").unwrap();
    let backend = MacosRead::open(&root).unwrap();
    let backend: &dyn ReadBackend = &backend;
    assert!(backend.implements(ReadTool::Read));
    assert!(!backend.implements(ReadTool::List));
    assert!(!backend.implements(ReadTool::Grep));
    failed(
        &backend.turn_guidance(&SecretExclusions::default(), &stop()),
        UNAVAILABLE,
    );
    let before = CONTENT_READS.get();
    let operation = prepared(backend, "file", &SecretExclusions::default());
    assert_eq!(CONTENT_READS.get(), before);
    assert_eq!(
        operation.run(&stop()).unwrap(),
        "     1\tfirst\n     2\tsecond\n"
    );
    let range = ReadTool::Read
        .validate(&serde_json::from_value(json!({"path":"file","offset":2,"limit":1})).unwrap())
        .unwrap();
    let Prepared::Ready(operation) = backend.prepare(&range, &SecretExclusions::default(), &stop())
    else {
        panic!("read expected")
    };
    assert_eq!(operation.run(&stop()).unwrap(), "     2\tsecond\n");
    let absolute = fs::canonicalize(root.join("file")).unwrap();
    assert!(
        read(backend, absolute.to_str().unwrap())
            .unwrap()
            .contains("first")
    );
}

#[test]
fn native_preparation_keeps_missing_and_nonregular_errors_without_opening_content() {
    let root = Scratch::created("macos-read-errors");
    fs::create_dir(root.join("directory")).unwrap();
    fifo(&root.join("fifo"));
    let backend = MacosRead::open(&root).unwrap();
    let missing = prepared(&backend, "missing", &SecretExclusions::default());
    fs::write(root.join("missing"), b"not adopted").unwrap();
    assert!(
        matches!(missing.run(&stop()),Err(ReadFailure::Io(error)) if error.kind()==io::ErrorKind::NotFound)
    );
    for path in ["directory", "fifo"] {
        failed(&read(&backend, path), "not a regular file");
    }
    failed(&read(&backend, "../outside"), "direct worktree file");
    failed(&read(&backend, "directory/file"), "direct worktree file");
    fs::write(root.join("binary"), b"\xff").unwrap();
    failed(&read(&backend, "binary"), "not UTF-8");
}

#[test]
fn native_symlink_controls_keep_inside_and_outside_aliases_unoffered() {
    let fixture = Scratch::created("macos-read-links");
    fs::create_dir(fixture.join("work")).unwrap();
    fs::write(fixture.join("work/file"), b"inside").unwrap();
    fs::write(fixture.join("outside"), b"outside unread canary").unwrap();
    symlink("file", fixture.join("work/inside-link")).unwrap();
    symlink(fixture.join("outside"), fixture.join("work/outside-link")).unwrap();
    let backend = MacosRead::open(&fixture.join("work")).unwrap();
    for path in ["inside-link", "outside-link"] {
        failed(
            &read(&backend, path),
            "aliases require separate integration",
        );
    }
    assert!(read(&backend, "file").unwrap().contains("inside"));
}

#[test]
fn native_exclusions_are_held_per_call_and_folded_before_metadata_preparation() {
    let root = Scratch::created("macos-read-exclusions");
    fs::write(root.join("Restricted.TXT"), b"unread fixture canary").unwrap();
    fs::write(root.join(".env"), b"unread fixture canary").unwrap();
    let backend = MacosRead::open(&root).unwrap();
    let exclusions = SecretExclusions::new(["restricted.txt".parse().unwrap()]);
    for path in ["Restricted.TXT", "RESTRICTED.txt", ".env"] {
        assert!(matches!(
            backend.prepare(&call(path), &exclusions, &stop()),
            Prepared::Excluded
        ));
    }
    let operation = prepared(&backend, "Restricted.TXT", &SecretExclusions::default());
    assert!(matches!(
        backend.prepare(&call("Restricted.TXT"), &exclusions, &stop()),
        Prepared::Excluded
    ));
    assert!(
        operation
            .run(&stop())
            .unwrap()
            .contains("unread fixture canary")
    );
}

#[test]
fn native_replacement_and_link_count_changes_discard_candidate_bytes() {
    let root = Scratch::created("macos-read-changes");
    fs::write(root.join("file"), b"original").unwrap();
    let backend = MacosRead::open(&root).unwrap();
    let operation = prepared(&backend, "file", &SecretExclusions::default());
    fs::rename(root.join("file"), root.join("retired")).unwrap();
    fs::write(root.join("file"), b"\xffreplacement unread").unwrap();
    failed(&operation.run(&stop()), "changed");
    fs::write(root.join("file"), b"multiply linked remains readable").unwrap();
    fs::hard_link(root.join("file"), root.join("alias")).unwrap();
    assert!(read(&backend, "file").unwrap().contains("multiply linked"));
    let operation = prepared(&backend, "file", &SecretExclusions::default());
    fs::hard_link(root.join("file"), root.join("another")).unwrap();
    failed(&operation.run(&stop()), "changed");
}

#[test]
fn native_fifo_swapped_after_selection_is_closed_before_any_read() {
    let root = Scratch::created("macos-read-fifo-race");
    fs::write(root.join("file"), b"original").unwrap();
    let backend = MacosRead::open(&root).unwrap();
    let operation = prepared(&backend, "file", &SecretExclusions::default());
    fs::remove_file(root.join("file")).unwrap();
    fifo(&root.join("file"));
    let _reader = rustix::fs::openat(
        rustix::fs::CWD,
        root.join("file"),
        OFlags::RDONLY | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .unwrap();
    let _writer = rustix::fs::openat(
        rustix::fs::CWD,
        root.join("file"),
        OFlags::WRONLY | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .unwrap();
    let before = CONTENT_READS.get();
    failed(&operation.run(&stop()), "changed");
    assert_eq!(
        CONTENT_READS.get(),
        before,
        "changed FIFO reached a content read"
    );
}

#[test]
fn native_original_root_replacement_and_stopping_never_release_content() {
    let fixture = Scratch::created("macos-read-root");
    fs::create_dir(fixture.join("work")).unwrap();
    fs::write(fixture.join("work/file"), b"original").unwrap();
    let backend = MacosRead::open(&fixture.join("work")).unwrap();
    let operation = prepared(&backend, "file", &SecretExclusions::default());
    fs::rename(fixture.join("work"), fixture.join("retired")).unwrap();
    fs::create_dir(fixture.join("work")).unwrap();
    fs::write(fixture.join("work/file"), b"unread replacement").unwrap();
    failed(&operation.run(&stop()), "changed");
    let cancel = stop();
    cancel.cancel().cancel();
    let operation = backend.prepare(&call("file"), &SecretExclusions::default(), &cancel);
    let Prepared::Ready(operation) = operation else {
        panic!("stopped read expected")
    };
    assert!(matches!(
        operation.run(&cancel),
        Err(ReadFailure::Stopped(_))
    ));
    assert_eq!(
        fs::read(fixture.join("work/file")).unwrap(),
        b"unread replacement"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_case_and_normalization_lookup_oracle_executes_the_real_read_backend() {
    let root = Scratch::created("macos-read-case-oracle");
    fs::write(root.join("CaseFile.txt"), b"case oracle").unwrap();
    fs::write(root.join("\u{e9}.txt"), b"normalization oracle").unwrap();
    let backend = MacosRead::open(&root).unwrap();
    assert!(
        read(&backend, "casefile.TXT")
            .unwrap()
            .contains("case oracle"),
        "runner must provide case-insensitive native lookup"
    );
    assert!(
        read(&backend, "e\u{301}.txt")
            .unwrap()
            .contains("normalization oracle")
    );
    let canonical = file_path(&File::open(root.join("\u{e9}.txt")).unwrap()).unwrap();
    let canonical = canonical.file_name().unwrap().to_str().unwrap();
    let requested = match canonical {
        "\u{e9}.txt" => "E\u{301}.TXT",
        "e\u{301}.txt" => "\u{c9}.TXT",
        other => panic!("unexpected native canonical spelling: {other:?}"),
    };
    let exclusions = SecretExclusions::new([canonical.parse().unwrap()]);
    let operation = prepared(&backend, requested, &exclusions);
    let before = CONTENT_READS.get();
    failed(&operation.run(&stop()), EXCLUDED);
    assert_eq!(
        CONTENT_READS.get(),
        before,
        "canonical exclusion reached content"
    );
}

#[test]
fn native_whole_file_bound_and_expired_deadline_release_no_partial_result() {
    let root = Scratch::created("macos-read-bounds");
    let file = File::create(root.join("large")).unwrap();
    file.set_len(u64::try_from(MAX_FILE_BYTES + 1).unwrap())
        .unwrap();
    let backend = MacosRead::open(&root).unwrap();
    failed(&read(&backend, "large"), "8 MiB");
    let expired = Stop::new(CancellationToken::new(), Instant::now());
    let Prepared::Ready(operation) =
        backend.prepare(&call("large"), &SecretExclusions::default(), &expired)
    else {
        panic!("stopped read expected")
    };
    assert!(matches!(
        operation.run(&expired),
        Err(ReadFailure::Stopped(_))
    ));
}
