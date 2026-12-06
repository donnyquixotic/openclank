use serde_json::json;

use super::*;
use crate::tools::WriteTool;

fn call(tool: WriteTool, args: serde_json::Value) -> WriteCall {
    let serde_json::Value::Object(args) = args else {
        unreachable!("the arguments are an object")
    };
    tool.validate(&args).unwrap()
}

fn edit(old: &str, new: &str) -> EditArgs {
    match call(
        WriteTool::Edit,
        json!({"path": "src/lib.rs", "old_string": old, "new_string": new}),
    ) {
        WriteCall::Edit(args) => args,
        WriteCall::Write(_) => unreachable!("an edit validates as an edit"),
    }
}

fn failure(result: Result<Vec<u8>, WriteFailure>) -> (EditClass, String) {
    match result {
        Err(WriteFailure::Edit { class, message }) => (class, message),
        other => panic!("expected a classified failure, got {other:?}"),
    }
}

#[test]
fn an_edit_replaces_its_one_occurrence_and_keeps_every_other_byte() {
    let before = b"a\r\n\xff\xfe old \r\nz";
    let after = apply_edit(&edit("old", "new"), before).unwrap();
    assert_eq!(after, b"a\r\n\xff\xfe new \r\nz");
}

#[test]
fn lines_shown_without_their_carriage_returns_match_a_windows_file_and_keep_its_endings() {
    let before = b"fn a() {\r\n    one();\r\n}\r\n";
    let after = apply_edit(&edit("    one();\n}", "    one();\n    two();\n}"), before).unwrap();
    assert_eq!(after, b"fn a() {\r\n    one();\r\n    two();\r\n}\r\n");
    // A file with Unix endings is matched exactly, as before.
    assert_eq!(
        failure(apply_edit(&edit("one\r\ntwo", "x"), b"one\ntwo")).0,
        EditClass::NoMatch
    );
}

#[test]
fn an_empty_or_unchanged_replacement_is_malformed() {
    assert_eq!(
        failure(apply_edit(&edit("", "x"), b"x")),
        (
            EditClass::Malformed,
            "old_string is empty (edit class: malformed).".to_owned()
        )
    );
    assert_eq!(
        failure(apply_edit(&edit("x", "x"), b"x")),
        (
            EditClass::Malformed,
            "old_string and new_string are identical (edit class: malformed).".to_owned()
        )
    );
}

#[test]
fn a_missing_string_is_no_match() {
    assert_eq!(
        failure(apply_edit(&edit("absent", "x"), b"present")),
        (
            EditClass::NoMatch,
            "old_string was not found in src/lib.rs; read the file again and copy the text exactly (edit class: no_match).".to_owned()
        )
    );
}

#[test]
fn a_repeated_string_is_ambiguous_with_its_count() {
    assert_eq!(
        failure(apply_edit(&edit("x", "y"), b"x x x")),
        (
            EditClass::Ambiguous,
            "old_string occurs 3 times in src/lib.rs; include enough surrounding text to make it unique (edit class: ambiguous).".to_owned()
        )
    );
}

#[test]
fn overlapping_occurrences_are_ambiguous() {
    for (old, before, count) in [
        ("aa", &b"aaa"[..], 2),
        ("aa", b"aaaaa", 4),
        ("abab", b"xabababab", 3),
        ("aab", b"aaabaab aab", 3),
    ] {
        let (class, message) = failure(apply_edit(&edit(old, "b"), before));
        assert_eq!(class, EditClass::Ambiguous);
        assert!(
            message.starts_with(&format!("old_string occurs {count} times")),
            "{old} in {before:?}: {message}"
        );
    }
}

#[test]
fn a_repetitive_file_and_string_are_counted_in_linear_time() {
    let old = "a".repeat(crate::tools::MAX_EDIT_STRING_BYTES);
    let before = vec![b'a'; 8 * 1024 * 1024];
    let started = std::time::Instant::now();
    let (class, message) = failure(apply_edit(&edit(&old, "b"), &before));
    assert_eq!(class, EditClass::Ambiguous);
    let count = before.len() - old.len() + 1;
    assert!(message.starts_with(&format!("old_string occurs {count} times")));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn stale_failures_name_the_path_and_the_class() {
    let WriteFailure::Edit { class, message } = not_read("a.rs") else {
        unreachable!()
    };
    assert_eq!(class, EditClass::Stale);
    assert_eq!(
        message,
        "a.rs was not read in this session; read it before editing (edit class: stale)."
    );
    let WriteFailure::Edit { class, message } = changed_since_read("a.rs") else {
        unreachable!()
    };
    assert_eq!(class, EditClass::Stale);
    assert_eq!(
        message,
        "a.rs changed since it was last read; read it again before editing (edit class: stale)."
    );
}

#[test]
fn an_edit_is_described_by_its_changed_lines_with_context() {
    let before = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    let call = WriteCall::Edit(edit("5", "five"));
    let after = apply_edit(&edit("5", "five"), before).unwrap();
    assert_eq!(
        describe(&call, Some(before), &after),
        "edit src/lib.rs (+1 -1)\n@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
    );
}

#[test]
fn a_new_file_is_described_whole_with_its_line_count() {
    let write = |content: &str| {
        call(
            WriteTool::Write,
            json!({"path": "new.txt", "content": content}),
        )
    };
    assert_eq!(
        describe(&write("one"), None, b"one"),
        "write new.txt (new file, 1 line)\n@@ -0,0 +1 @@\n+one\n\\ No newline at end of file\n"
    );
    assert_eq!(
        describe(&write("a\nb\n"), None, b"a\nb\n"),
        "write new.txt (new file, 2 lines)\n@@ -0,0 +1,2 @@\n+a\n+b\n"
    );
    assert_eq!(
        describe(&write(""), None, b""),
        "write new.txt (new file, 0 lines)\n"
    );
}

#[test]
fn a_replaced_file_is_described_by_its_diff() {
    let call = call(
        WriteTool::Write,
        json!({"path": "a.txt", "content": "a\nc\n"}),
    );
    assert_eq!(
        describe(&call, Some(b"a\nb\nd\n"), b"a\nc\n"),
        "write a.txt (+1 -2)\n@@ -1,3 +1,2 @@\n a\n-b\n-d\n+c\n"
    );
}
