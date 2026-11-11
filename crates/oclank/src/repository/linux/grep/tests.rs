use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{Prepared, ReadBackend, ReadCall, ReadTool, Stopped};
use tokio_util::sync::CancellationToken;

use super::super::tests::{repository, stop, without_absences};
use super::*;
use crate::filesystem::identity::context::descendants::entries::MAX_ENTRIES;

fn grep_args(value: &serde_json::Value) -> GrepArgs {
    match ReadTool::Grep.validate(value.as_object().unwrap()).unwrap() {
        ReadCall::Grep(args) => args,
        other => panic!("{other:?}"),
    }
}

fn grep(reads: &RepositoryReads, value: &serde_json::Value) -> Result<String, String> {
    reads
        .grep(&grep_args(value), &stop())
        .map(|text| without_absences(&text))
        .map_err(|error| error.to_string())
}

#[test]
fn a_search_matches_lines_under_the_listing_rules() {
    let Some((scratch, mut reads)) = repository(&[
        (".gitignore", b"target/\n"),
        ("src/lib.rs", b"fn alpha() {}\nfn beta() {}\n"),
        ("src/deep/mod.rs", b"// alpha again\n"),
        ("target/out.rs", b"fn alpha() {}\n"),
        (".env", b"alpha=secret"),
        ("data.bin", b"alpha\xff"),
        ("README.md", b"Alpha docs\n"),
    ]) else {
        return;
    };
    let work = scratch.join("work");
    symlink(work.join("src/lib.rs"), work.join("linked.rs")).unwrap();
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "alpha"})).unwrap(),
        "src/deep/mod.rs:1: // alpha again\nsrc/lib.rs:1: fn alpha() {}\n[1 files skipped as too large or not text; 1 excluded entries not searched; 1 links not followed.]\n"
    );
    assert_eq!(
        grep(
            &reads,
            &serde_json::json!({"pattern": "^alpha", "ignore_case": true, "path": "README.md"})
        )
        .unwrap(),
        "README.md:1: Alpha docs\n"
    );
    assert_eq!(
        grep(
            &reads,
            &serde_json::json!({"pattern": "beta", "path": "src"})
        )
        .unwrap(),
        "src/lib.rs:2: fn beta() {}\n"
    );
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "zeta"})).unwrap(),
        "No matches.\n[1 files skipped as too large or not text; 1 excluded entries not searched; 1 links not followed.]\n"
    );
    assert!(
        grep(&reads, &serde_json::json!({"pattern": "("}))
            .unwrap_err()
            .contains("not valid")
    );
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "a", "path": "nope"})).unwrap(),
        "The path nope does not exist."
    );
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "a", "path": ".env"})).unwrap_err(),
        EXCLUDED
    );
    assert!(matches!(
        reads.prepare(
            &ReadCall::Grep(grep_args(
                &serde_json::json!({"pattern": "a", "path": ".env"})
            )),
            &reads.exclusions,
            &stop()
        ),
        Prepared::Excluded
    ));
    reads.exclusions = SecretExclusions::new(["src/deep/**".parse().unwrap()]);
    assert_eq!(
        grep(
            &reads,
            &serde_json::json!({"pattern": "alpha", "path": "src"})
        )
        .unwrap(),
        "src/lib.rs:1: fn alpha() {}\n[1 excluded entries not searched.]\n"
    );
}

#[test]
fn a_search_stops_at_its_bounds_and_says_so() {
    let many = "match\n".repeat(MAX_MATCHES + 10);
    let Some((_scratch, reads)) = repository(&[("many.txt", many.as_bytes())]) else {
        return;
    };
    let shown = grep(&reads, &serde_json::json!({"pattern": "match"})).unwrap();
    assert_eq!(
        shown
            .lines()
            .filter(|line| line.starts_with("many.txt:"))
            .count(),
        MAX_MATCHES
    );
    assert!(shown.ends_with("narrow the pattern or path.]\n"), "{shown}");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = reads.grep(
        &grep_args(&serde_json::json!({"pattern": "match"})),
        &Stop::new(cancel, Instant::now() + Duration::from_secs(10)),
    );
    assert!(
        matches!(stopped, Err(ReadFailure::Stopped(Stopped::Cancelled))),
        "{stopped:?}"
    );
}

#[test]
fn a_search_stays_within_its_byte_bound_with_its_note() {
    // Matches of this width fill the bound to within a note's length.
    let wide = format!("{}\n", "w".repeat(482)).repeat(150);
    let Some((_scratch, reads)) = repository(&[
        ("wide.txt", wide.as_bytes()),
        ("data.bin", b"w\xff"),
        (".env", b"w"),
    ]) else {
        return;
    };
    let shown = grep(&reads, &serde_json::json!({"pattern": "w"})).unwrap();
    assert!(shown.len() <= MAX_MATCH_BYTES, "{}", shown.len());
    assert!(shown.contains("narrow the pattern or path"), "{shown}");
    assert!(shown.contains("1 excluded entries"), "{shown}");
}

#[test]
fn excluded_rules_do_not_hide_files_from_a_search() {
    let Some((_scratch, mut reads)) =
        repository(&[(".gitignore", b"target/\n"), ("target/out.rs", b"alpha\n")])
    else {
        return;
    };
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "alpha"})).unwrap(),
        "No matches.\n"
    );
    reads.exclusions = SecretExclusions::new([".gitignore".parse().unwrap()]);
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "alpha"})).unwrap(),
        "target/out.rs:1: alpha\n[1 excluded entries not searched.]\n"
    );
}

#[test]
fn a_failure_found_while_preparing_a_search_is_what_it_reports() {
    let Some((scratch, reads)) = repository(&[("real/a.txt", b"alpha\n")]) else {
        return;
    };
    let work = scratch.join("work");
    symlink("../../outside", work.join("swap")).unwrap();
    let call = ReadCall::Grep(grep_args(
        &serde_json::json!({"pattern": "alpha", "path": "swap/a.txt"}),
    ));
    let Prepared::Ready(prepared) = reads.prepare(&call, &reads.exclusions, &stop()) else {
        panic!("a link leaving the worktree is refused, not excluded");
    };
    // What preparation found stands even though the path now resolves.
    fs::remove_file(work.join("swap")).unwrap();
    fs::rename(work.join("real"), work.join("swap")).unwrap();
    assert!(
        grep(
            &reads,
            &serde_json::json!({"pattern": "alpha", "path": "swap/a.txt"})
        )
        .is_ok()
    );
    assert!(prepared.run(&stop()).is_err());
}

#[test]
fn a_named_file_or_directory_is_prepared_and_searched() {
    let Some((_scratch, reads)) =
        repository(&[("README.md", b"alpha\n"), ("src/lib.rs", b"alpha\n")])
    else {
        return;
    };
    for (path, shown) in [
        ("README.md", "README.md:1: alpha\n"),
        ("src", "src/lib.rs:1: alpha\n"),
        (".", "README.md:1: alpha\nsrc/lib.rs:1: alpha\n"),
        ("nope.md", "The path nope.md does not exist."),
    ] {
        let call = ReadCall::Grep(grep_args(
            &serde_json::json!({"pattern": "alpha", "path": path}),
        ));
        let Prepared::Ready(prepared) = reads.prepare(&call, &reads.exclusions, &stop()) else {
            panic!("{path} is not excluded");
        };
        let result = prepared.run(&stop()).unwrap();
        assert_eq!(without_absences(&result), shown, "{path}");
    }
}

#[test]
fn a_cut_directory_says_more_may_match() {
    let Some((scratch, reads)) = repository(&[(".gitignore", b"*.o\n")]) else {
        return;
    };
    let work = scratch.join("work");
    for index in 0..=MAX_ENTRIES {
        fs::write(work.join(format!("{index}.o")), b"").unwrap();
    }
    let shown = grep(&reads, &serde_json::json!({"pattern": "alpha"})).unwrap();
    assert!(shown.starts_with("No matches.\n"), "{shown}");
    assert!(shown.contains("only the first were searched"), "{shown}");
}

#[test]
fn hard_linked_files_are_skipped_and_counted() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"alpha\n"), ("c.txt", b"alpha\n")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::hard_link(work.join("a.txt"), work.join("b.txt")).unwrap();
    assert_eq!(
        grep(&reads, &serde_json::json!({"pattern": "alpha"})).unwrap(),
        "c.txt:1: alpha\n[2 files skipped with more than one hard link.]\n"
    );
}

#[test]
fn a_named_hard_linked_file_is_refused_as_read_refuses_it() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"alpha\n")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::hard_link(work.join("a.txt"), work.join("b.txt")).unwrap();
    let call = ReadCall::Grep(grep_args(
        &serde_json::json!({"pattern": "alpha", "path": "a.txt"}),
    ));
    let Prepared::Ready(prepared) = reads.prepare(&call, &reads.exclusions, &stop()) else {
        panic!("a hard-linked file is refused, not excluded");
    };
    // The refusal stands though the file has a single link by the run.
    fs::remove_file(work.join("b.txt")).unwrap();
    let failure = prepared.run(&stop()).unwrap_err().to_string();
    assert!(failure.contains("more than one hard link"), "{failure}");
}
