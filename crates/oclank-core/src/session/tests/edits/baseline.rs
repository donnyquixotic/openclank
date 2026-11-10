//! The undo baseline of an edit: published under its intent's seq before
//! the intent, once per path per turn, never for a creation or a file that
//! holds a credential, and refusing the call when it cannot be stored.

use std::io;
use std::path::Path;

use super::*;

const PAYLOADS: &str = "/data/sessions/s/payloads";

/// Every baseline the session directory holds, by key.
fn baselines(fs: &SimFs) -> Vec<(String, Vec<u8>)> {
    fs.snapshot()
        .into_iter()
        .filter(|(path, _)| path.parent() == Some(Path::new(PAYLOADS)))
        .filter_map(|(path, bytes)| {
            let name = path.file_name()?.to_str()?.to_owned();
            name.ends_with("-preimage").then_some((name, bytes))
        })
        .collect()
}

/// The seq of every `tool_intent` the record holds, in order.
fn intent_seqs(fs: &SimFs) -> Vec<u64> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap())
        .filter(|record| matches!(record.body, RecordBody::ToolIntent(_)))
        .map(|record| record.seq.0)
        .collect()
}

/// An edit of `src/lib.rs` from `before` to `after`.
fn edit_of(before: &[u8], after: &[u8]) -> Change {
    Change {
        target: Target::Existing(Preimage {
            path: "src/lib.rs".to_owned(),
            hash: ContentHash::of(before),
            mode: Some(Mode::Regular),
        }),
        after: AfterImage {
            hash: ContentHash::of(after),
            mode: Mode::Regular,
        },
        display: "edit src/lib.rs\n".to_owned(),
    }
}

#[test]
fn the_baseline_is_published_under_the_intent_before_it() {
    let (edits, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::new(Writes::plain()),
    )
    .turn();
    let [intent] = intent_seqs(&edits.fs)[..] else {
        panic!("expected one intent");
    };
    assert_eq!(
        baselines(&edits.fs),
        [(format!("{intent}-preimage"), b"before".to_vec())]
    );
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
}

#[test]
fn a_baseline_that_cannot_be_stored_refuses_the_edit_before_its_intent() {
    let writes = Arc::new(Writes::plain());
    let edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    edits
        .fs
        .fail_syncs_of(Path::new(PAYLOADS), io::ErrorKind::StorageFull);
    let (edits, bodies) = edits.turn();
    let outcome = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(outcome.status, ToolStatus::Error);
    assert_eq!(
        result_text(&outcome),
        format!(
            "Could not store the undo baseline for src/lib.rs: {}; nothing was written.",
            io::ErrorKind::StorageFull
        )
    );
    assert_eq!(intent_seqs(&edits.fs), Vec::<u64>::new());
    assert!(!writes.log().contains(&"install".to_owned()));
}

#[test]
fn a_file_holding_a_credential_keeps_no_baseline_and_says_so() {
    let held = format!("key = {KNOWN}\n").into_bytes();
    let change = edit_of(&held, b"after");
    let writes = Arc::new(
        Writes::plain()
            .holding(&held)
            .preparing(move |call, _| (spellings(call.path()), Script::Ready(change.clone()))),
    );
    let (edits, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    )
    .turn();
    let outcome = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(outcome.status, ToolStatus::Ok);
    assert!(
        result_text(&outcome).ends_with(
            "Undo is unavailable for this path: it holds a credential, which is never stored."
        ),
        "{}",
        result_text(&outcome)
    );
    assert_eq!(baselines(&edits.fs), []);
}

#[test]
fn a_creation_publishes_no_baseline() {
    let creation = Change {
        target: Target::Created("src/new.rs".to_owned()),
        ..change()
    };
    let writes = Arc::new(
        Writes::plain()
            .preparing(move |call, _| (spellings(call.path()), Script::Ready(creation.clone()))),
    );
    let (edits, _) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/new.rs")]), reply("done")],
        writes,
    )
    .turn();
    assert_eq!(intent_seqs(&edits.fs).len(), 1);
    assert_eq!(baselines(&edits.fs), []);
}

#[test]
fn a_path_left_by_this_turn_publishes_no_second_baseline() {
    // The second edit starts where the first left the file; the third
    // finds it changed by someone else since.
    let changes = Mutex::new(vec![
        edit_of(b"other", b"third"),
        edit_of(b"after", b"second"),
        edit_of(b"before", b"after"),
    ]);
    let writes = Arc::new(
        Writes::plain()
            .holding(b"after")
            .holding(b"other")
            .preparing(move |call, _| {
                let change = changes.lock().unwrap().pop().unwrap();
                (spellings(call.path()), Script::Ready(change))
            }),
    );
    let (edits, _) = Edits::new(
        PermissionMode::AutoEdit,
        vec![
            outputs(&[
                edit("a", "src/lib.rs"),
                edit("b", "src/lib.rs"),
                edit("c", "src/lib.rs"),
            ]),
            reply("done"),
        ],
        writes,
    )
    .turn();
    let [first, _, third] = intent_seqs(&edits.fs)[..] else {
        panic!("expected three intents");
    };
    let mut expected = vec![
        (format!("{first}-preimage"), b"before".to_vec()),
        (format!("{third}-preimage"), b"other".to_vec()),
    ];
    expected.sort();
    assert_eq!(baselines(&edits.fs), expected);
}

#[test]
fn each_turn_keeps_its_own_baseline() {
    // The second turn's edit starts where the first turn left the file,
    // and undoing the second turn needs that state.
    let changes = Mutex::new(vec![
        edit_of(b"after", b"second"),
        edit_of(b"before", b"after"),
    ]);
    let writes = Arc::new(Writes::plain().holding(b"after").preparing(move |call, _| {
        let change = changes.lock().unwrap().pop().unwrap();
        (spellings(call.path()), Script::Ready(change))
    }));
    let (edits, _) = Edits::new(
        PermissionMode::AutoEdit,
        vec![
            outputs(&[edit("a", "src/lib.rs")]),
            reply("done"),
            outputs(&[edit("b", "src/lib.rs")]),
            reply("again"),
        ],
        writes,
    )
    .turn();
    let (edits, _) = edits.turn();
    let [first, second] = intent_seqs(&edits.fs)[..] else {
        panic!("expected two intents");
    };
    let mut expected = vec![
        (format!("{first}-preimage"), b"before".to_vec()),
        (format!("{second}-preimage"), b"after".to_vec()),
    ];
    expected.sort();
    assert_eq!(baselines(&edits.fs), expected);
}

#[test]
fn contents_possibly_installed_without_a_baseline_say_so() {
    let held = format!("key = {KNOWN}\n").into_bytes();
    let change = edit_of(&held, b"after");
    let writes = Arc::new(
        Writes::plain()
            .holding(&held)
            .preparing(move |call, _| (spellings(call.path()), Script::Ready(change.clone())))
            .installing(|_| {
                Err(InstallFailure::Io {
                    message: "src/lib.rs now holds the new contents, but a sync failed.".to_owned(),
                    installed: true,
                })
            }),
    );
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    )
    .turn();
    let outcome = outcome(&bodies, ops(&bodies)[0]);
    assert_eq!(outcome.status, ToolStatus::Error);
    assert!(
        result_text(&outcome).ends_with("it holds a credential, which is never stored."),
        "{}",
        result_text(&outcome)
    );
}

#[test]
fn the_note_survives_a_long_diagnostic() {
    let held = format!("key = {KNOWN}\n").into_bytes();
    let change = edit_of(&held, b"after");
    let writes = Arc::new(
        Writes::plain()
            .holding(&held)
            .preparing(move |call, _| (spellings(call.path()), Script::Ready(change.clone())))
            .installing(|_| {
                Err(InstallFailure::Io {
                    message: "x".repeat(10 * 1024),
                    installed: true,
                })
            }),
    );
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    )
    .turn();
    let outcome = outcome(&bodies, ops(&bodies)[0]);
    assert!(
        result_text(&outcome).ends_with("it holds a credential, which is never stored."),
        "the note is kept when the diagnostic is cut"
    );
}
