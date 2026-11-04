//! New Git claims bind the whole header chain before repairs or collection.

use super::*;
use serde_json::Value;

fn git() -> Value {
    json!({"git_dir":"/missing/common/worktrees/w","common_dir":"/missing/common"})
}

fn three_segments() -> SimFs {
    let fs = rotated_session();
    reopen(&fs).writer.rotate().unwrap();
    fs
}

fn edit_headers(fs: &SimFs, mut edit: impl FnMut(u64, &mut Value)) {
    for segment in 1..=3 {
        let mut output = String::new();
        for line in String::from_utf8(file(fs, segment)).unwrap().lines() {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "header" {
                edit(value["segment"].as_u64().unwrap(), &mut value);
            } else if value["type"] == "segment_closed" {
                let header = &mut value["next_header"];
                edit(header["segment"].as_u64().unwrap(), header);
            }
            output.push_str(&serde_json::to_string(&value).unwrap());
            output.push('\n');
        }
        fs.put(&layout().segment(segment), output.as_bytes());
    }
}

fn leave_repair_and_gc_work(fs: &SimFs, missing_successor: bool) {
    if missing_successor {
        fs.remove_for_test(&layout().segment(3));
    } else {
        let bytes = [file(fs, 3), b"{\"torn".to_vec()].concat();
        fs.put(&layout().segment(3), &bytes);
    }
    fs.put(&layout().repair_marker_tmp(), b"leftover");
    fs.put(
        &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
        b"orphan",
    );
}

#[test]
fn git_identity_rejects_root_changes_rebinding_or_disappearance_before_mutation() {
    for mode in 0..7 {
        for missing_successor in [false, true] {
            let fs = three_segments();
            edit_headers(&fs, |segment, header| {
                if mode < 5 || segment >= 3 {
                    header["git"] = git();
                }
                if segment == 2 {
                    match mode {
                        0 | 5 => header["repository"] = json!("/changed"),
                        1 | 6 => header["worktree"] = json!("/changed"),
                        2 => header["git"]["git_dir"] = json!("/changed"),
                        3 => header["git"]["common_dir"] = json!("/changed"),
                        4 => {
                            header.as_object_mut().unwrap().remove("git");
                        }
                        _ => unreachable!(),
                    }
                }
            });
            leave_repair_and_gc_work(&fs, missing_successor);
            assert_refused_unchanged(
                &fs,
                |error| matches!(error, OpenError::Corrupt {reason, ..} if reason == "inconsistent header identity"),
            );
        }
    }
}

#[test]
fn git_identity_allows_stable_later_introduction_and_preserves_legacy_root_differences() {
    for introduced in [false, true] {
        let fs = three_segments();
        edit_headers(&fs, |segment, header| {
            if introduced {
                if segment >= 2 {
                    header["git"] = git();
                }
            } else if segment == 2 {
                header["repository"] = json!("/legacy/repository");
                header["worktree"] = json!("/legacy/worktree");
            }
        });
        let mut opened = reopen(&fs);
        let headers: Vec<_> = opened
            .records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::Header(header) => Some(header),
                _ => None,
            })
            .collect();
        assert_eq!(headers.len(), 3);
        assert!(headers[0].git.is_none());
        assert_eq!(headers[1].git.is_some(), introduced);
        opened.writer.rotate().unwrap();
        drop(opened);
        let again = reopen(&fs);
        let last = again
            .records
            .iter()
            .rev()
            .find_map(|record| match &record.body {
                RecordBody::Header(header) => Some(header),
                _ => None,
            })
            .unwrap();
        assert_eq!(last.git.is_some(), introduced);
    }
}

#[test]
fn malformed_git_identity_is_corrupt_before_tail_repair_and_gc() {
    for invalid in [
        json!(null),
        json!(["a", "b"]),
        json!({"git_dir":"a"}),
        json!({"git_dir":"a\nb","common_dir":"c"}),
        json!({"git_dir":"a","common_dir":"x".repeat(4097)}),
    ] {
        let fs = three_segments();
        edit_headers(&fs, |_, header| {
            header["git"] = invalid.clone();
        });
        leave_repair_and_gc_work(&fs, false);
        assert_refused_unchanged(&fs, is_corrupt);
    }
}
