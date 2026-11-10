use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use oclank_core::permissions::{SecretExclusions, builtin_policy};
use oclank_core::record::{EditClass, PermissionMode, Policy, SandboxKind, SandboxState};
use oclank_core::redact::Redactor;
use oclank_core::tools::{ReadCall, ReadTool, WriteTool};
use serde_json::json;

use super::super::tests::{repository, stop};
use super::super::{RepositoryDiscovery, observe};
use super::*;
use crate::fixture::Scratch;

pub(super) fn policy() -> Policy {
    builtin_policy(
        PermissionMode::AutoEdit,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

pub(super) fn restrictions(policy: Policy) -> FileRestrictions {
    FileRestrictions::new(Arc::new(policy), Arc::new(Redactor::new()))
}

fn validated(tool: WriteTool, args: &serde_json::Value) -> WriteCall {
    tool.validate(args.as_object().unwrap()).unwrap()
}

pub(super) fn edit(path: &str, old: &str, new: &str) -> WriteCall {
    validated(
        WriteTool::Edit,
        &json!({"path": path, "old_string": old, "new_string": new}),
    )
}

pub(super) fn write(path: &str, content: &str) -> WriteCall {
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
pub(super) fn failure(reads: &RepositoryReads, call: &WriteCall) -> (Option<EditClass>, String) {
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

pub(super) fn read(reads: &RepositoryReads, path: &str) {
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

/// The tools of another session on the same worktree.
pub(super) fn another_session(scratch: &Scratch, reads: &RepositoryReads) -> RepositoryReads {
    let data = scratch.join("data");
    let discovery = RepositoryDiscovery::within_fixture(&scratch.join("work"), scratch).unwrap();
    RepositoryReads::new(observe(&discovery, &data).unwrap(), reads.worktree.clone())
}

pub(super) fn not_read_message(path: &str) -> String {
    format!("{path} was not read in this session; read it before editing (edit class: stale).")
}

pub(super) fn changed_message(path: &str) -> String {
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
    assert!(matches!(prepared.found, Found::Existing(_)));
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
    let other = another_session(&scratch, &reads);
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
    assert!(matches!(prepared.found, Found::Absent { missing: 1, .. }));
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
        Found::Absent { missing: 0, .. }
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
    let work = scratch.join("work");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        work.join("src/pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RWXU,
        0,
    )
    .unwrap();
    symlink("src", work.join("linked")).unwrap();
    symlink("../../outside.rs", work.join("src/leaving.rs")).unwrap();
    let refusal = |path: &str| failure(&reads, &write(path, "y"));
    assert_eq!(refusal("src"), (None, DIRECTORY.to_owned()));
    assert_eq!(refusal("."), (None, DIRECTORY.to_owned()));
    assert_eq!(
        refusal("linked"),
        (None, DIRECTORY.to_owned()),
        "a link to a directory"
    );
    assert_eq!(refusal("src/pipe"), (None, NOT_REGULAR.to_owned()));
    assert_eq!(
        refusal("src/leaving.rs"),
        (None, super::super::resolve::LEAVES.to_owned())
    );
    assert_eq!(
        refusal("../outside.rs"),
        (
            None,
            "The path is outside the repository worktree.".to_owned()
        )
    );
    assert_eq!(
        spelled(&prepare(&reads, &write("src/leaving.rs", "y"))),
        [("src/leaving.rs".to_owned(), SpellingRole::Replaced)],
        "a refusal is published only after its spelling passes the live check"
    );
}

#[test]
fn edits_through_links_are_prepared_for_their_target() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"one\n")]) else {
        return;
    };
    let work = scratch.join("work");
    symlink("src/lib.rs", work.join("cfg")).unwrap();
    symlink("made/file.txt", work.join("dangling")).unwrap();
    // A read through the link observes its target.
    read(&reads, "cfg");
    let prepared = prepare(&reads, &edit("cfg", "one", "two"));
    assert_eq!(
        spelled(&prepared),
        [
            ("src/lib.rs".to_owned(), SpellingRole::Replaced),
            ("cfg".to_owned(), SpellingRole::Replaced),
        ]
    );
    let change = prepared.result.unwrap().change;
    assert_eq!(change.path(), "src/lib.rs");
    assert_eq!(
        change.display,
        "edit cfg\nResolved src/lib.rs through a link.\n@@ -1 +1 @@\n-one\n+two\n"
    );
    let creation = ready(&reads, &write("dangling", "x"));
    assert_eq!(
        creation.change.target,
        Target::Created("made/file.txt".to_owned())
    );
    assert!(matches!(creation.found, Found::Absent { missing: 0, .. }));
    assert!(fs::symlink_metadata(work.join("cfg")).unwrap().is_symlink());
}

#[test]
fn every_spelling_of_a_linked_target_is_restricted() {
    let Some((scratch, reads)) = repository(&[("vendor/lib.rs", b"x"), ("public/item", b"x")])
    else {
        return;
    };
    let work = scratch.join("work");
    symlink("vendor/lib.rs", work.join("v")).unwrap();
    symlink("guarded", work.join("a")).unwrap();
    symlink("public", work.join("guarded")).unwrap();
    let mut restricted = policy();
    restricted.protected_paths = vec!["vendor".to_owned(), "guarded".to_owned()];
    assert_eq!(
        denial(&reads, &write("v", "y"), restricted.clone()),
        Some(PolicyDenial::ProtectedPath),
        "the target's spelling"
    );
    assert_eq!(
        denial(&reads, &write("a/item", "y"), restricted),
        Some(PolicyDenial::ProtectedPath),
        "a spelling met on the way"
    );
    read(&reads, "v");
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

mod observed;

#[test]
fn a_retargeted_link_needs_a_read_of_its_new_target() {
    let Some((scratch, reads)) = repository(&[("first.rs", b"one\n"), ("second.rs", b"one\n")])
    else {
        return;
    };
    let link = scratch.join("work/current.rs");
    symlink("first.rs", &link).unwrap();
    read(&reads, "current.rs");
    fs::remove_file(&link).unwrap();
    symlink("second.rs", &link).unwrap();
    assert_eq!(
        failure(&reads, &edit("current.rs", "one", "two")),
        (Some(EditClass::Stale), not_read_message("current.rs")),
        "an observation of the old target never authorizes the new one"
    );
}
