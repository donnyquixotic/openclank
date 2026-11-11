use std::fs;
use std::os::unix::fs::symlink;

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{Prepared, ReadBackend, ReadCall, ReadTool};

use super::super::tests::{repository, stop, without_absences};
use super::*;

fn args(path: &str) -> ListArgs {
    let call = ReadTool::List
        .validate(serde_json::json!({"path": path}).as_object().unwrap())
        .unwrap();
    match call {
        ReadCall::List(args) => args,
        other => panic!("{other:?}"),
    }
}

fn list(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    reads
        .list(&args(path), &stop())
        .map(|text| without_absences(&text))
        .map_err(|error| error.to_string())
}

#[test]
fn a_listing_sorts_entries_and_counts_what_it_leaves_out() {
    let Some((scratch, mut reads)) = repository(&[
        (".gitignore", b"target/\n*.log\n!keep.log\n"),
        ("src/lib.rs", b"x"),
        ("src/.gitignore", b"generated.rs\n"),
        ("src/generated.rs", b"x"),
        ("src/main.rs", b"x"),
        ("target/debug/app", b"x"),
        ("build.log", b"x"),
        ("keep.log", b"x"),
        (".env", b"KEY=1"),
        ("README.md", b"x"),
        ("private/notes.txt", b"x"),
    ]) else {
        return;
    };
    let work = scratch.join("work");
    symlink(work.join("README.md"), work.join("linked.md")).unwrap();
    symlink("src", work.join("linked-dir")).unwrap();
    symlink(".env", work.join("secret-link")).unwrap();
    symlink("../../outside", work.join("leaving")).unwrap();
    symlink("missing", work.join("dangling")).unwrap();
    assert_eq!(
        list(&reads, ".").unwrap(),
        ".gitignore\nREADME.md\nkeep.log\nlinked-dir -> src/\nlinked.md -> README.md\nprivate/\nsrc/\n[Omitted: 3 ignored; 2 excluded; 2 links or other kinds.]\n"
    );
    assert_eq!(
        list(&reads, "src").unwrap(),
        ".gitignore\nlib.rs\nmain.rs\n[Omitted: 1 ignored.]\n"
    );
    // An ignored directory listed by name is shown, its contents too.
    assert_eq!(list(&reads, "target").unwrap(), "debug/\n");
    assert_eq!(
        list(&reads, "nowhere").unwrap(),
        "The directory nowhere does not exist."
    );
    assert!(
        list(&reads, "README.md")
            .unwrap_err()
            .contains("not a directory")
    );
    assert!(list(&reads, "..").unwrap_err().contains("outside"));

    reads.exclusions = SecretExclusions::new(["private".parse().unwrap()]);
    assert!(list(&reads, ".").unwrap().contains("3 excluded"));
    assert_eq!(list(&reads, "private").unwrap_err(), EXCLUDED);
    assert!(matches!(
        reads.prepare(&ReadCall::List(args("private")), &reads.exclusions, &stop()),
        Prepared::Excluded
    ));
    assert!(reads.implements(ReadTool::List));
}

#[test]
fn a_nested_rule_overrides_its_ancestors_and_braces_are_literal() {
    let nested = format!("{}x{}\n", "{".repeat(40_000), "}".repeat(40_000));
    let Some((_scratch, reads)) = repository(&[
        (".gitignore", b"*.log\n{a,b}.txt\n[x-}].md\n"),
        ("src/.gitignore", b"!keep.log\n"),
        ("src/keep.log", b"x"),
        ("src/other.log", b"x"),
        ("{a,b}.txt", b"x"),
        ("a.txt", b"x"),
        ("y.md", b"x"),
        ("bom/.gitignore", "\u{feff}*.txt\n".as_bytes()),
        ("bom/kept.md", b"x"),
        ("bom/dropped.txt", b"x"),
        ("deep/.gitignore", nested.as_bytes()),
        ("deep/x", b"x"),
    ]) else {
        return;
    };
    assert_eq!(
        list(&reads, "src").unwrap(),
        ".gitignore\nkeep.log\n[Omitted: 1 ignored.]\n"
    );
    // Git has no brace alternation: the rule names the file `{a,b}.txt`.
    let root = list(&reads, ".").unwrap();
    assert!(
        root.contains("a.txt\n") && !root.contains("{a,b}.txt"),
        "{root}"
    );
    // A class keeps its braces: `[x-}]` is a range that holds `y`.
    assert!(!root.contains("y.md"), "{root}");
    // A leading byte order mark is not part of the first rule.
    assert_eq!(
        list(&reads, "bom").unwrap(),
        ".gitignore\nkept.md\n[Omitted: 1 ignored.]\n"
    );
    // A deeply nested group neither expands nor exhausts the stack.
    assert_eq!(list(&reads, "deep").unwrap(), ".gitignore\nx\n");
}

#[test]
fn excluded_rule_and_guidance_files_are_never_read() {
    let Some((_scratch, mut reads)) = repository(&[
        (".gitignore", b"*.log\n"),
        ("build.log", b"x"),
        ("src/.gitignore", b"*.rs\n"),
        ("src/lib.rs", b"x"),
        ("docs/AGENTS.md", b"Hidden guidance."),
        ("docs/a.md", b"x"),
    ]) else {
        return;
    };
    reads.exclusions = SecretExclusions::new([
        ".gitignore".parse().unwrap(),
        "src/.gitignore".parse().unwrap(),
        "docs/AGENTS.md".parse().unwrap(),
    ]);
    assert_eq!(
        list(&reads, ".").unwrap(),
        "build.log\ndocs/\nsrc/\n[Omitted: 1 ignored; 1 excluded.]\n"
    );
    assert_eq!(
        list(&reads, "src").unwrap(),
        "lib.rs\n[Omitted: 1 excluded.]\n"
    );
    let docs = reads.list(&args("docs"), &stop()).unwrap();
    assert!(!docs.contains("Hidden guidance"), "{docs}");
    assert!(docs.contains("guidance source(s) omitted"), "{docs}");
}

#[test]
fn a_listing_stays_within_its_bound_and_says_what_it_cut() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let work = scratch.join("work");
    for index in 0..200 {
        fs::write(work.join(format!("{index:03}{}", "n".repeat(252))), b"x").unwrap();
    }
    let shown = list(&reads, ".").unwrap();
    assert!(shown.len() <= MAX_SHOWN_BYTES, "{}", shown.len());
    assert!(shown.contains("more entries not shown"), "{shown}");

    let many: Vec<String> = (0..=MAX_SHOWN).map(|index| format!("{index}")).collect();
    let omitted = Omitted {
        ignored: MAX_ENTRIES,
        excluded: MAX_ENTRIES,
        other: MAX_ENTRIES,
    };
    let rendered = render(&many, &omitted, true);
    assert!(rendered.contains("1 more entries not shown"), "{rendered}");
    let long: Vec<String> = (0..MAX_ENTRIES).map(|_| "n".repeat(255)).collect();
    assert!(render(&long, &omitted, true).len() <= MAX_SHOWN_BYTES);
}

#[test]
fn a_failure_found_while_preparing_a_listing_is_what_it_reports() {
    let Some((scratch, reads)) = repository(&[("real/a.txt", b"x")]) else {
        return;
    };
    let work = scratch.join("work");
    symlink("../../outside", work.join("swap")).unwrap();
    let Prepared::Ready(prepared) =
        reads.prepare(&ReadCall::List(args("swap")), &reads.exclusions, &stop())
    else {
        panic!("a link leaving the worktree is refused, not excluded");
    };
    // The link becomes a directory before the listing runs.
    fs::remove_file(work.join("swap")).unwrap();
    fs::create_dir(work.join("swap")).unwrap();
    assert!(list(&reads, "swap").is_ok());
    assert!(prepared.run(&stop()).is_err());
}

#[test]
fn a_listing_attaches_guidance_of_its_scope() {
    let Some((_scratch, reads)) = repository(&[
        ("AGENTS.md", b"Root."),
        ("docs/AGENTS.md", b"Docs."),
        ("docs/a.md", b"x"),
    ]) else {
        return;
    };
    reads.turn_guidance(&reads.exclusions, &stop()).unwrap();
    assert_eq!(
        reads.list(&args("docs"), &stop()).unwrap(),
        "Repository guidance from docs/AGENTS.md (applies to docs/):\nDocs.\n\nAGENTS.md\na.md\n"
    );
}

#[test]
fn a_linked_ignore_file_applies_no_rules() {
    let Some((scratch, reads)) = repository(&[("rules.txt", b"*.log\n"), ("app.log", b"x")]) else {
        return;
    };
    symlink("rules.txt", scratch.join("work/.gitignore")).unwrap();
    let listed = list(&reads, ".").unwrap();
    assert!(listed.contains("app.log\n"), "{listed}");
    assert!(listed.contains(".gitignore -> rules.txt\n"), "{listed}");
}
