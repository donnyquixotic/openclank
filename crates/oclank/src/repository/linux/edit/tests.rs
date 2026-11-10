use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use oclank_core::permissions::{SecretExclusions, builtin_policy};
use oclank_core::record::{EditClass, PermissionMode, Policy, SandboxKind, SandboxState};
use oclank_core::redact::Redactor;
use oclank_core::tools::{Prepared as ReadPrepared, ReadBackend, ReadCall, ReadTool, WriteTool};
use serde_json::json;

use super::super::tests::{repository, stop};
use super::super::{Observation, RepositoryDiscovery, observe};
use super::*;

fn policy() -> Policy {
    builtin_policy(
        PermissionMode::AutoEdit,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

fn restrictions(policy: Policy) -> FileRestrictions {
    FileRestrictions::new(Arc::new(policy), Arc::new(Redactor::new()))
}

fn validated(tool: WriteTool, args: &serde_json::Value) -> WriteCall {
    tool.validate(args.as_object().unwrap()).unwrap()
}

fn edit(path: &str, old: &str, new: &str) -> WriteCall {
    validated(
        WriteTool::Edit,
        &json!({"path": path, "old_string": old, "new_string": new}),
    )
}

fn write(path: &str, content: &str) -> WriteCall {
    validated(WriteTool::Write, &json!({"path": path, "content": content}))
}

fn prepare(reads: &RepositoryReads, call: &WriteCall) -> Prepared {
    reads.prepare_edit(call, &restrictions(policy()), &stop())
}

fn ready(reads: &RepositoryReads, call: &WriteCall) -> PreparedEdit {
    match prepare(reads, call).result {
        Ok(prepared) => prepared,
        Err(refusal) => panic!("{refusal:?}"),
    }
}

/// The class and message of a call that cannot apply.
fn failure(reads: &RepositoryReads, call: &WriteCall) -> (Option<EditClass>, String) {
    match prepare(reads, call).result {
        Err(Refusal::Failed(WriteFailure::Edit { class, message })) => (Some(class), message),
        Err(Refusal::Failed(failure)) => (None, failure.to_string()),
        other => panic!("{:?}", other.map(|prepared| prepared.change)),
    }
}

fn denial(reads: &RepositoryReads, call: &WriteCall, policy: Policy) -> Option<PolicyDenial> {
    match reads
        .prepare_edit(call, &restrictions(policy), &stop())
        .result
    {
        Err(Refusal::Denied(denial)) => Some(denial),
        _ => None,
    }
}

fn read(reads: &RepositoryReads, path: &str) {
    let call = ReadTool::Read
        .validate(
            json!({"path": path, "offset": 1, "limit": 1})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let ReadCall::Read(args) = call else {
        unreachable!("a read validates as a read")
    };
    reads.read(&args, &stop()).unwrap();
}

fn not_read_message(path: &str) -> String {
    format!("{path} was not read in this session; read it before editing (edit class: stale).")
}

fn changed_message(path: &str) -> String {
    format!(
        "{path} changed since it was last read; read it again before editing (edit class: stale)."
    )
}

fn spelled(prepared: &Prepared) -> Vec<(String, SpellingRole)> {
    prepared
        .spellings
        .iter()
        .map(|spelling| {
            let names: Vec<&str> = spelling
                .components()
                .iter()
                .map(|name| std::str::from_utf8(name).unwrap())
                .collect();
            (names.join("/"), spelling.role())
        })
        .collect()
}

#[test]
fn an_edit_of_a_file_read_in_this_session_is_computed_and_described() {
    let Some((_scratch, reads)) = repository(&[("src/lib.rs", b"one\ntwo\nthree\n")]) else {
        return;
    };
    // A read of one line still observes the whole file.
    read(&reads, "src/lib.rs");
    let call = edit("src/lib.rs", "two", "2");
    let prepared = ready(&reads, &call);
    assert_eq!(prepared.names, ["src", "lib.rs"]);
    assert!(matches!(prepared.found, Found::Existing));
    assert_eq!(prepared.after, b"one\n2\nthree\n");
    assert_eq!(
        prepared.change,
        Change {
            target: Target::Existing(Preimage {
                path: "src/lib.rs".to_owned(),
                hash: ContentHash::of(b"one\ntwo\nthree\n"),
                mode: Some(Mode::Regular),
            }),
            after: AfterImage {
                hash: ContentHash::of(b"one\n2\nthree\n"),
                mode: Mode::Regular,
            },
            display: "edit src/lib.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n".to_owned(),
        }
    );
    assert_eq!(
        spelled(&prepare(&reads, &call)),
        [("src/lib.rs".to_owned(), SpellingRole::Replaced)]
    );
}

#[test]
fn an_executable_file_keeps_its_mode() {
    let Some((scratch, reads)) = repository(&[("run.sh", b"echo a\n")]) else {
        return;
    };
    let path = scratch.join("work/run.sh");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    read(&reads, "run.sh");
    let change = ready(&reads, &write("run.sh", "echo b\n")).change;
    assert_eq!(change.after.mode, Mode::Executable);
    assert_eq!(change.preimage().unwrap().mode, Some(Mode::Executable));
    assert_eq!(
        change.display,
        "write run.sh\n@@ -1 +1 @@\n-echo a\n+echo b\n"
    );
}

#[test]
fn only_a_complete_read_in_this_session_is_an_observation() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"fn a() {}\n")]) else {
        return;
    };
    let call = edit("src/lib.rs", "a", "b");
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), not_read_message("src/lib.rs"))
    );
    let ReadCall::Grep(grep) = ReadTool::Grep
        .validate(json!({"pattern": "fn"}).as_object().unwrap())
        .unwrap()
    else {
        unreachable!("a search validates as a search")
    };
    reads.grep(&grep, &stop()).unwrap();
    let ReadCall::List(list) = ReadTool::List
        .validate(json!({"path": "src"}).as_object().unwrap())
        .unwrap()
    else {
        unreachable!("a listing validates as a listing")
    };
    reads.list(&list, &stop()).unwrap();
    assert_eq!(failure(&reads, &call).0, Some(EditClass::Stale));
    assert_eq!(
        failure(&reads, &write("src/lib.rs", "x")),
        (Some(EditClass::Stale), not_read_message("src/lib.rs")),
        "a write replacing an existing file needs a read too"
    );
    read(&reads, "src/lib.rs");
    let discovery = RepositoryDiscovery::within_fixture(&scratch.join("work"), &scratch).unwrap();
    let other = RepositoryReads::new(
        observe(&discovery, &scratch.join("data")).unwrap(),
        reads.worktree.clone(),
    );
    assert_eq!(
        failure(&other, &call).0,
        Some(EditClass::Stale),
        "another session's read is not this one's"
    );
    assert_eq!(ready(&reads, &call).after, b"fn b() {}\n");
}

#[test]
fn a_file_changed_since_its_read_is_stale_and_its_observation_retired() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let path = scratch.join("work/a.txt");
    let call = edit("a.txt", "before", "after");
    read(&reads, "a.txt");
    fs::write(&path, b"changed\n").unwrap();
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), changed_message("a.txt"))
    );
    fs::write(&path, b"before\n").unwrap();
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), not_read_message("a.txt")),
        "a detected change retires the observation"
    );
    read(&reads, "a.txt");
    // The same bytes in another object are not the file that was read.
    fs::write(scratch.join("work/a.new"), b"before\n").unwrap();
    fs::rename(scratch.join("work/a.new"), &path).unwrap();
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), changed_message("a.txt"))
    );
}

/// Prepares and runs the read of `path` as a session does.
fn read_through_backend(reads: &RepositoryReads, path: &str) -> Result<String, ReadFailure> {
    let call = ReadTool::Read
        .validate(json!({"path": path}).as_object().unwrap())
        .unwrap();
    match reads.prepare(&call, &stop()) {
        ReadPrepared::Ready(read) => read.run(&stop()),
        ReadPrepared::Excluded => panic!("{path} is not excluded"),
    }
}

#[test]
fn a_failed_read_retires_the_earlier_observation() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"text\n"), ("src/b.txt", b"text\n")])
    else {
        return;
    };
    let work = scratch.join("work");
    // A read that fails when it runs: the file is a link by then.
    read(&reads, "a.txt");
    fs::rename(work.join("a.txt"), work.join("aside")).unwrap();
    symlink("aside", work.join("a.txt")).unwrap();
    assert!(read_through_backend(&reads, "a.txt").is_err());
    fs::remove_file(work.join("a.txt")).unwrap();
    fs::rename(work.join("aside"), work.join("a.txt")).unwrap();
    assert_eq!(
        failure(&reads, &edit("a.txt", "text", "new")),
        (Some(EditClass::Stale), not_read_message("a.txt"))
    );
    // A read that fails in preparation: its parent is a link by then, and
    // moving the directory leaves the file's own stamp unchanged.
    read(&reads, "src/b.txt");
    fs::rename(work.join("src"), work.join("moved")).unwrap();
    symlink("moved", work.join("src")).unwrap();
    assert!(read_through_backend(&reads, "src/b.txt").is_err());
    fs::remove_file(work.join("src")).unwrap();
    fs::rename(work.join("moved"), work.join("src")).unwrap();
    assert_eq!(
        failure(&reads, &edit("src/b.txt", "text", "new")),
        (Some(EditClass::Stale), not_read_message("src/b.txt"))
    );
}

#[test]
fn a_change_the_acquisition_detects_is_a_change_since_the_read() {
    for change in [
        ContentError::Changed,
        ContentError::Selection(SelectionError::Changed),
        ContentError::Selection(SelectionError::Profile(RegularFileError::Changed)),
    ] {
        assert!(is_change(&change), "{change:?}");
    }
    assert!(!is_change(&ContentError::TooLarge));
    assert!(!is_change(&ContentError::Selection(SelectionError::Io(
        io::ErrorKind::PermissionDenied.into()
    ))));
}

#[test]
fn replacements_that_cannot_apply_are_classified() {
    let Some((_scratch, reads)) = repository(&[("a.txt", b"x and x\n")]) else {
        return;
    };
    read(&reads, "a.txt");
    assert_eq!(
        failure(&reads, &edit("a.txt", "y", "z")).0,
        Some(EditClass::NoMatch)
    );
    assert_eq!(
        failure(&reads, &edit("a.txt", "x", "z")).0,
        Some(EditClass::Ambiguous)
    );
    assert_eq!(
        failure(&reads, &edit("a.txt", "", "z")).0,
        Some(EditClass::Malformed)
    );
    assert_eq!(
        failure(&reads, &edit("a.txt", "x", "x")).0,
        Some(EditClass::Malformed)
    );
}

#[test]
fn a_write_creates_an_absent_file_and_its_missing_directories_without_a_read() {
    let Some((_scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    let call = write("src/a/b/new.rs", "fn new() {}\n");
    let prepared = prepare(&reads, &call);
    assert_eq!(
        spelled(&prepared),
        [
            ("src/a".to_owned(), SpellingRole::Created),
            ("src/a/b".to_owned(), SpellingRole::Created),
            ("src/a/b/new.rs".to_owned(), SpellingRole::Created),
        ]
    );
    let prepared = prepared.result.unwrap();
    assert!(matches!(prepared.found, Found::Absent(1)));
    assert_eq!(prepared.after, b"fn new() {}\n");
    assert_eq!(
        prepared.change.target,
        Target::Created("src/a/b/new.rs".to_owned())
    );
    assert_eq!(prepared.change.observed_absent(), ["src/a/b/new.rs"]);
    assert_eq!(prepared.change.after.mode, Mode::Regular);
    assert_eq!(
        prepared.change.display,
        "write src/a/b/new.rs (new file, 1 line)\n@@ -0,0 +1 @@\n+fn new() {}\n"
    );
    assert!(matches!(
        ready(&reads, &write("top.rs", "")).found,
        Found::Absent(0)
    ));
}

#[test]
fn an_edit_of_an_absent_file_is_refused() {
    let Some((_scratch, reads)) = repository(&[]) else {
        return;
    };
    assert_eq!(
        failure(&reads, &edit("new.rs", "a", "b")),
        (
            None,
            "new.rs does not exist; create it with write.".to_owned()
        )
    );
}

#[test]
fn restricted_spellings_are_denied_before_any_content_is_opened() {
    let Some((_scratch, reads)) = repository(&[
        ("vendor/lib.rs", b"x"),
        ("private/notes.txt", b"x"),
        ("gen", b"x"),
    ]) else {
        return;
    };
    let mut restricted = policy();
    restricted.secret_exclusions = Some(SecretExclusions::new(["private/**".parse().unwrap()]));
    restricted.protected_paths = vec!["vendor".to_owned(), "gen/*.rs".to_owned(), "out".to_owned()];
    // None of these files was read, so a denial rather than `stale` shows
    // that classification came before the observation and the content.
    let denied = |call: &WriteCall| denial(&reads, call, restricted.clone());
    assert_eq!(
        denied(&edit("vendor/lib.rs", "x", "y")),
        Some(PolicyDenial::ProtectedPath)
    );
    assert_eq!(
        denied(&write("private/notes.txt", "y")),
        Some(PolicyDenial::SecretExclusion)
    );
    assert_eq!(
        denied(&write(".env", "y")),
        Some(PolicyDenial::SecretExclusion)
    );
    assert_eq!(
        denied(&write("out/deeper/new.rs", "y")),
        Some(PolicyDenial::ProtectedPath),
        "a protected directory the creation makes"
    );
    assert_eq!(
        denied(&write("gen", "y")),
        Some(PolicyDenial::ProtectedPath),
        "replacing a reserved entry"
    );
    assert_eq!(denied(&write("src/new.rs", "y")), None);
    assert_eq!(
        failure(&reads, &edit("vendor/lib.rs", "x", "y")).0,
        Some(EditClass::Stale),
        "the snapshot's restrictions are the ones checked"
    );
}

#[test]
fn targets_that_are_not_regular_files_are_refused() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    symlink("lib.rs", scratch.join("work/src/link.rs")).unwrap();
    symlink("src", scratch.join("work/linked")).unwrap();
    let refusal = |path: &str| failure(&reads, &write(path, "y"));
    assert_eq!(refusal("src"), (None, DIRECTORY.to_owned()));
    assert_eq!(refusal("."), (None, DIRECTORY.to_owned()));
    assert_eq!(refusal("src/link.rs"), (None, NOT_REGULAR.to_owned()));
    assert_eq!(
        refusal("linked/lib.rs"),
        (
            None,
            "A component of the path is not a directory.".to_owned()
        )
    );
    assert_eq!(
        refusal("../outside.rs"),
        (
            None,
            "The path is outside the repository worktree.".to_owned()
        )
    );
    assert_eq!(
        spelled(&prepare(&reads, &write("src/link.rs", "y"))),
        [("src/link.rs".to_owned(), SpellingRole::Replaced)],
        "a refusal is published only after its spelling passes the live check"
    );
}

#[test]
fn a_cancelled_preparation_stops() {
    let Some((_scratch, reads)) = repository(&[]) else {
        return;
    };
    let cancelled = stop();
    cancelled.cancel().cancel();
    let result = reads
        .prepare_edit(&write("new.rs", "x"), &restrictions(policy()), &cancelled)
        .result;
    assert!(
        matches!(
            result,
            Err(Refusal::Failed(WriteFailure::Stopped(
                oclank_core::tools::Stopped::Cancelled
            )))
        ),
        "{:?}",
        result.map(|prepared| prepared.change)
    );
}

#[test]
fn an_observation_whose_hash_differs_is_stale() {
    let Some((_scratch, reads)) = repository(&[("a.txt", b"text\n")]) else {
        return;
    };
    let stop = stop();
    let root = reads
        .reach
        .context
        .directory(stop.deadline(), stop.cancel())
        .unwrap();
    let selected = root
        .select_regular(OsStr::new("a.txt"), stop.deadline(), stop.cancel())
        .unwrap()
        .unwrap();
    // The same object with the same stamp but other bytes, which no change
    // on disk can leave behind, is still not what was read.
    let forged = Observation::new(selected.retain().unwrap(), ContentHash::of(b"other\n"));
    reads
        .observations()
        .unwrap()
        .record("a.txt".to_owned(), forged);
    let call = edit("a.txt", "text", "new");
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), changed_message("a.txt"))
    );
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), not_read_message("a.txt")),
        "a change found in the bytes retires the observation"
    );
}
