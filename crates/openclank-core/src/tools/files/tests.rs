use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::permissions::Exclusions;
use crate::record::{EditClass, JsonObject};
use crate::scratch::Scratch;
use crate::tools::{ReadCall, ReadTool, WriteCall, WriteFailure, WriteTool};

fn tools(root: &Scratch) -> FileTools {
    FileTools::new(
        Workspace::open(root, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(30),
    )
}

fn args(value: Value) -> JsonObject {
    serde_json::from_value(value).unwrap()
}

fn read_call(tool: ReadTool, value: Value) -> ReadCall {
    tool.validate(&args(value)).unwrap()
}

fn write_call(tool: WriteTool, value: Value) -> WriteCall {
    tool.validate(&args(value)).unwrap()
}

/// Runs a read tool as the session does once it is allowed.
fn run(tools: &FileTools, tool: ReadTool, value: Value) -> Result<String, ReadFailure> {
    let call = read_call(tool, value);
    let location = tools.workspace().locate(call.path()).unwrap();
    let none = Exclusions::default();
    match &call {
        ReadCall::Read(args) => tools.read(args, &location, &none, &stop()),
        ReadCall::List(_) => tools.list(&location, &none, &stop()),
        ReadCall::Glob(args) => tools.glob(args, &location, &none, &stop()),
        ReadCall::Grep(args) => tools.grep(args, &location, &none, &stop()),
    }
}

/// Computes and saves a change as the session does once it is allowed.
fn change(tools: &FileTools, tool: WriteTool, value: Value) -> Result<String, WriteFailure> {
    let call = write_call(tool, value);
    let location = tools.workspace().locate(call.path()).unwrap();
    let change = tools.prepare(&call, &location)?;
    Ok(tools.save(&change, &Exclusions::default()).unwrap())
}

fn edit_class(failure: WriteFailure) -> EditClass {
    match failure {
        WriteFailure::Edit { class, .. } => class,
        other => panic!("not an edit failure: {other}"),
    }
}

#[test]
fn a_read_shows_numbered_lines_and_refuses_what_is_not_text() {
    let root = Scratch::new();
    root.file("src/lib.rs", "one\ntwo\nthree\n");
    root.file("blob.bin", "abc\u{0}def\n");
    let tools = tools(&root);
    assert_eq!(
        run(
            &tools,
            ReadTool::Read,
            json!({"path": "src/lib.rs", "offset": 2, "limit": 1})
        )
        .unwrap(),
        "     2\ttwo\n[Lines 2-2 of 3; read from line 3 for more.]\n"
    );
    for path in ["blob.bin", "src"] {
        assert!(matches!(
            run(&tools, ReadTool::Read, json!({"path": path})),
            Err(ReadFailure::Failed(_))
        ));
    }
    assert!(matches!(
        run(&tools, ReadTool::Read, json!({"path": "missing.rs"})),
        Err(ReadFailure::Io(_))
    ));
}

#[test]
fn guidance_comes_from_the_personal_file_and_the_repository_down_to_the_workspace() {
    let root = Scratch::new();
    root.file(".git/HEAD", "ref: refs/heads/main\n");
    root.file("AGENTS.md", "Top rules.");
    root.file("crates/AGENTS.md", "Crate rules.\n");
    root.file("crates/core/src/AGENTS.md", "Nested rules.");
    let personal = root.file("personal/AGENTS.md", "Mine.");
    let workspace = Workspace::open(&root.join("crates/core"), &[]).unwrap();
    let tools = FileTools::new(
        workspace,
        Some(&personal),
        &Exclusions::default(),
        Arc::default(),
    );
    let guidance = tools.guidance();
    let order: Vec<_> = ["Mine.", "Top rules.", "Crate rules."]
        .into_iter()
        .map(|text| guidance.find(text).unwrap())
        .collect();
    assert!(order.is_sorted(), "{guidance}");
    assert!(guidance.starts_with("The user's own guidance from "));
    assert!(guidance.contains(" (applies to every project):\nMine.\n"));
    assert!(guidance.contains("Repository guidance from crates/AGENTS.md (applies to crates/):"));
    assert!(!guidance.contains("Nested rules."));
    assert_eq!(tools.project_guidance(), ["AGENTS.md", "crates/AGENTS.md"]);

    root.file("crates/core/src/lib.rs", "fn main() {}\n");
    let first = run(&tools, ReadTool::Read, json!({"path": "src/lib.rs"})).unwrap();
    assert!(
        first.starts_with(
            "Repository guidance from src/AGENTS.md (applies to src/):\nNested rules.\n"
        )
    );
    let second = run(&tools, ReadTool::Read, json!({"path": "src/lib.rs"})).unwrap();
    assert!(!second.contains("Nested rules."));
}

/// The tools of a session whose redactor holds `key`.
fn tools_knowing(root: &Scratch, key: &str) -> FileTools {
    let mut redactor = Redactor::new();
    redactor.add_key(key).unwrap();
    FileTools::new(
        Workspace::open(root, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::new(redactor),
    )
}

#[test]
fn a_key_across_a_grep_or_guidance_cut_is_redacted_before_it() {
    let key = "hunter2-hunter2";
    let root = Scratch::new();
    fs::create_dir(root.join(".git")).unwrap();
    // The key's last characters would fall past grep's 500-character cut.
    root.file("long.txt", &format!("{}{key} after\n", "y".repeat(495)));
    let tools = tools_knowing(&root, key);
    let found = run(
        &tools,
        ReadTool::Grep,
        json!({"pattern": "yyy", "path": "."}),
    )
    .unwrap();
    assert!(!found.contains("hunter"), "{found}");
    assert!(found.contains(&"y".repeat(495)), "{found}");
    // And past the 32 KiB cut of nested guidance.
    let label = "Repository guidance from src/AGENTS.md (applies to src/):\n";
    let padding = "x".repeat(32 * 1024 - label.len() - 5);
    root.file("src/AGENTS.md", &format!("{padding}{key} tail"));
    root.file("src/lib.rs", "fn main() {}\n");
    let read = run(&tools, ReadTool::Read, json!({"path": "src/lib.rs"})).unwrap();
    assert!(!read.contains("hunter"), "{read}");
    assert!(read.contains(&padding));
}

#[test]
fn a_write_beneath_nested_guidance_adds_it_once() {
    let root = Scratch::new();
    fs::create_dir(root.join(".git")).unwrap();
    root.file("src/AGENTS.md", "Nested rules.");
    let tools = tools(&root);
    let first = change(
        &tools,
        WriteTool::Write,
        json!({"path": "src/new.rs", "content": "fn f() {}\n"}),
    )
    .unwrap();
    assert!(
        first.starts_with(
            "Repository guidance from src/AGENTS.md (applies to src/):\nNested rules.\n"
        ),
        "{first}"
    );
    assert!(first.ends_with("new.rs (10 bytes)."), "{first}");
    let read = run(&tools, ReadTool::Read, json!({"path": "src/new.rs"})).unwrap();
    assert!(!read.contains("Nested rules."));
}

#[test]
fn listings_and_searches_skip_ignored_excluded_and_git_entries() {
    let root = Scratch::new();
    fs::create_dir(root.join(".git")).unwrap();
    root.file(".gitignore", "target/\ngenerated.rs\n");
    root.file("src/generated.rs", "needle\n");
    root.file("target/out.rs", "needle\n");
    root.file(".env", "needle\n");
    root.file("src/lib.rs", "a\nneedle here\n");
    root.file("src/Main.rs", "NEEDLE\n");
    root.file("README.md", "needle\n");
    root.file("checkouts/.gitignore", "/*\n");
    root.file("checkouts/agent/src/lib.rs", "needle\n");
    let tools = tools(&root);
    assert_eq!(
        run(&tools, ReadTool::List, json!({})).unwrap(),
        ".gitignore\nREADME.md\ncheckouts/\nsrc/\n"
    );
    assert_eq!(
        run(&tools, ReadTool::List, json!({"path": "checkouts"})).unwrap(),
        "No entries; ignored files are skipped.\n"
    );
    assert_eq!(
        run(&tools, ReadTool::Glob, json!({"pattern": "*.toml"})).unwrap(),
        "No files match; ignored files are skipped.\n"
    );
    let found = run(&tools, ReadTool::Grep, json!({"pattern": "needle"})).unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(
        found,
        format!("README.md:1: needle\nsrc{sep}lib.rs:2: needle here\n")
    );
    let narrowed = run(
        &tools,
        ReadTool::Grep,
        json!({"pattern": "needle", "glob": "*.rs", "ignore_case": true}),
    )
    .unwrap();
    assert_eq!(
        narrowed,
        format!("src{sep}Main.rs:1: NEEDLE\nsrc{sep}lib.rs:2: needle here\n")
    );
    let globbed = run(&tools, ReadTool::Glob, json!({"pattern": "*.rs"})).unwrap();
    let mut paths: Vec<_> = globbed.lines().collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [format!("src{sep}Main.rs"), format!("src{sep}lib.rs")]
    );
    assert_eq!(
        run(&tools, ReadTool::Grep, json!({"pattern": "absent"})).unwrap(),
        "No matches; ignored files are skipped.\n"
    );
    assert!(matches!(
        run(&tools, ReadTool::Grep, json!({"pattern": "("})),
        Err(ReadFailure::Failed(_))
    ));
}

#[test]
fn a_search_that_is_cancelled_stops() {
    let root = Scratch::new();
    root.file("a.txt", "x\n");
    let tools = tools(&root);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let call = read_call(ReadTool::Grep, json!({"pattern": "x"}));
    let ReadCall::Grep(args) = &call else {
        unreachable!()
    };
    let location = tools.workspace().locate(".").unwrap();
    let stopped = Stop::new(cancel, Instant::now() + Duration::from_secs(30));
    assert!(matches!(
        tools.grep(args, &location, &Exclusions::default(), &stopped),
        Err(ReadFailure::Stopped(Stopped::Cancelled))
    ));
}

#[test]
fn an_edit_needs_a_read_and_applies_after_other_changes_when_still_unique() {
    let root = Scratch::new();
    let path = root.file("notes.txt", "alpha\nbeta\n");
    let tools = tools(&root);
    let edit = |old: &str, new: &str| {
        change(
            &tools,
            WriteTool::Edit,
            json!({"path": "notes.txt", "old_string": old, "new_string": new}),
        )
    };
    assert_eq!(
        edit_class(edit("alpha", "ALPHA").unwrap_err()),
        EditClass::Stale
    );
    run(&tools, ReadTool::Read, json!({"path": "notes.txt"})).unwrap();
    assert_eq!(
        edit("alpha", "ALPHA").unwrap(),
        "Wrote notes.txt (11 bytes)."
    );
    fs::write(&path, "ALPHA\nbeta\ngamma\n").unwrap();
    let noted = edit("beta", "BETA").unwrap();
    assert!(
        noted.contains("other changes since it was last read"),
        "{noted}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "ALPHA\nBETA\ngamma\n");
    fs::write(&path, "rewritten\n").unwrap();
    assert_eq!(
        edit_class(edit("gamma", "G").unwrap_err()),
        EditClass::Stale
    );
}

#[test]
fn an_unchanged_file_reports_why_an_edit_cannot_apply() {
    let root = Scratch::new();
    root.file("notes.txt", "same same\n");
    let tools = tools(&root);
    run(&tools, ReadTool::Read, json!({"path": "notes.txt"})).unwrap();
    let edit = |old: &str| {
        change(
            &tools,
            WriteTool::Edit,
            json!({"path": "notes.txt", "old_string": old, "new_string": "x"}),
        )
        .unwrap_err()
    };
    assert_eq!(edit_class(edit("absent")), EditClass::NoMatch);
    assert_eq!(edit_class(edit("same")), EditClass::Ambiguous);
    assert_eq!(edit_class(edit("")), EditClass::Malformed);
}

#[test]
fn a_write_creates_directories_and_replaces_only_an_up_to_date_file() {
    let root = Scratch::new();
    let tools = tools(&root);
    let write = |path: &str, content: &str| {
        change(
            &tools,
            WriteTool::Write,
            json!({"path": path, "content": content}),
        )
    };
    assert_eq!(
        write("a/b/new.txt", "hi").unwrap(),
        "Created a/b/new.txt (2 bytes).".replace('/', std::path::MAIN_SEPARATOR_STR)
    );
    assert_eq!(fs::read_to_string(root.join("a/b/new.txt")).unwrap(), "hi");
    assert_eq!(
        write("a/b/new.txt", "again").unwrap().split(' ').next(),
        Some("Wrote")
    );
    let existing = root.file("old.txt", "before");
    assert_eq!(
        edit_class(write("old.txt", "after").unwrap_err()),
        EditClass::Stale
    );
    run(&tools, ReadTool::Read, json!({"path": "old.txt"})).unwrap();
    fs::write(&existing, "changed").unwrap();
    assert_eq!(
        edit_class(write("old.txt", "after").unwrap_err()),
        EditClass::Stale
    );
    run(&tools, ReadTool::Read, json!({"path": "old.txt"})).unwrap();
    write("old.txt", "after").unwrap();
    assert_eq!(fs::read_to_string(&existing).unwrap(), "after");
    let leftovers: Vec<_> = fs::read_dir(&*root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().contains(".openclank-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_save_keeps_the_file_permissions() {
    let root = Scratch::new();
    let path = root.file("script.sh", "old");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();
    let tools = tools(&root);
    run(&tools, ReadTool::Read, json!({"path": "script.sh"})).unwrap();
    // Windows refuses to rename over a read-only file, so the check runs
    // where rename replaces it.
    if std::env::consts::FAMILY == "unix" {
        change(
            &tools,
            WriteTool::Write,
            json!({"path": "script.sh", "content": "new"}),
        )
        .unwrap();
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }
    let mut writable = fs::metadata(&path).unwrap().permissions();
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "lets the scratch directory be removed"
    )]
    writable.set_readonly(false);
    fs::set_permissions(&path, writable).unwrap();
}

/// The speed budgets hold in release builds, which the nightly run checks.
mod budgets {
    use super::*;

    #[test]
    #[ignore = "a release-mode budget the nightly run checks"]
    fn budget_grep_over_ten_thousand_files_takes_under_a_second() {
        let root = Scratch::new();
        for index in 0..10_000 {
            root.file(
                &format!("dir{}/file{index}.rs", index % 100),
                &format!("fn f{index}() {{}}\nconst X: u32 = {index};\n"),
            );
        }
        let tools = tools(&root);
        run(&tools, ReadTool::Grep, json!({"pattern": "absent"})).unwrap();
        let began = Instant::now();
        let found = run(&tools, ReadTool::Grep, json!({"pattern": r"f9999\("})).unwrap();
        let elapsed = began.elapsed();
        assert!(found.contains("file9999.rs"), "{found}");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    #[ignore = "a release-mode budget the nightly run checks"]
    fn budget_a_read_takes_under_50_ms_and_an_edit_under_100_ms() {
        let root = Scratch::new();
        let lines = "line of the file\n".repeat(1999) + "the last line\n";
        root.file("large.txt", &lines);
        let tools = tools(&root);
        let began = Instant::now();
        run(&tools, ReadTool::Read, json!({"path": "large.txt"})).unwrap();
        let read = began.elapsed();
        let began = Instant::now();
        change(
            &tools,
            WriteTool::Edit,
            json!({"path": "large.txt", "old_string": "the last line", "new_string": "the final line"}),
        )
        .unwrap();
        let edit = began.elapsed();
        assert!(read < Duration::from_millis(50), "{read:?}");
        assert!(edit < Duration::from_millis(100), "{edit:?}");
    }
}

#[test]
fn a_search_of_a_missing_path_fails_instead_of_finding_nothing() {
    let root = Scratch::new();
    let tools = tools(&root);
    for (tool, value) in [
        (ReadTool::Grep, json!({"pattern": "x", "path": "missing"})),
        (
            ReadTool::Glob,
            json!({"pattern": "*.rs", "path": "missing"}),
        ),
    ] {
        assert!(matches!(run(&tools, tool, value), Err(ReadFailure::Io(_))));
    }
}

#[test]
fn globs_narrow_a_single_file_search_and_negated_globs_drop_only_their_matches() {
    let root = Scratch::new();
    root.file("src/lib.rs", "needle\n");
    root.file("README.md", "needle\n");
    let tools = tools(&root);
    let single = run(
        &tools,
        ReadTool::Grep,
        json!({"pattern": "needle", "path": "src/lib.rs", "glob": "*.rs"}),
    )
    .unwrap();
    assert!(single.contains("lib.rs:1: needle"), "{single}");
    let negated = run(
        &tools,
        ReadTool::Grep,
        json!({"pattern": "needle", "glob": "!*.md"}),
    )
    .unwrap();
    assert!(
        negated.contains("lib.rs") && !negated.contains("README"),
        "{negated}"
    );
    let globbed = run(&tools, ReadTool::Glob, json!({"pattern": "!*.md"})).unwrap();
    assert!(
        globbed.contains("lib.rs") && !globbed.contains("README"),
        "{globbed}"
    );
}

#[test]
fn a_file_over_the_limit_is_named_by_grep_and_refused_by_read_and_write() {
    let root = Scratch::new();
    root.file("small.log", "needle\n");
    let big = root.file("big.log", "needle\n");
    fs::File::options()
        .write(true)
        .open(big)
        .unwrap()
        .set_len(MAX_EDIT_BYTES + 1)
        .unwrap();
    let tools = tools(&root);
    let skipped =
        "[Not searched, larger than 16 MiB: big.log. Search them with a shell command.]\n";
    assert_eq!(
        run(&tools, ReadTool::Grep, json!({"pattern": "needle"})).unwrap(),
        format!("small.log:1: needle\n{skipped}")
    );
    assert_eq!(
        run(&tools, ReadTool::Grep, json!({"pattern": "haystack"})).unwrap(),
        format!("No matches; ignored files are skipped.\n{skipped}")
    );
    let Err(ReadFailure::Failed(refused)) = run(&tools, ReadTool::Read, json!({"path": "big.log"}))
    else {
        panic!("read the big file");
    };
    assert_eq!(
        refused,
        "big.log is larger than 16 MiB, which read and grep don't open; search or page through it with a shell command."
    );
    let Err(WriteFailure::Refused(refused)) = change(
        &tools,
        WriteTool::Write,
        json!({"path": "big.log", "content": "x"}),
    ) else {
        panic!("wrote the big file");
    };
    assert_eq!(
        refused,
        "big.log is larger than 16 MiB, which edit and write don't replace; change it with a shell command."
    );
}

#[test]
fn a_listing_cut_at_its_limit_points_to_glob_for_the_rest() {
    let root = Scratch::new();
    for index in 0..=1000 {
        root.file(&format!("f{index:04}"), "");
    }
    let shown = run(&tools(&root), ReadTool::List, json!({})).unwrap();
    assert!(shown.ends_with(
        "f0999\n[Showing the first 1000 entries of more; use glob with a pattern here to find the others.]\n"
    ), "{}", &shown[shown.len() - 120..]);
}

#[test]
fn a_search_or_listing_past_30000_bytes_ends_at_a_whole_line_with_a_note() {
    let root = Scratch::new();
    // Each match is cut to 500 four-byte characters, about 2 KB a line.
    root.file("wide.txt", &format!("{}\n", "𝄞".repeat(600)).repeat(20));
    for index in 0..200 {
        root.file(&format!("dir/{index:03}{}", "n".repeat(200)), "");
    }
    root.file("big.txt", &format!("{}\n", "x".repeat(99)).repeat(500));
    let tools = tools(&root);
    let found = run(
        &tools,
        ReadTool::Grep,
        json!({"pattern": "𝄞", "path": "wide.txt"}),
    )
    .unwrap();
    let kept = (1..=14)
        .map(|line| format!("wide.txt:{line}: {} [line cut]\n", "𝄞".repeat(500)))
        .collect::<Vec<_>>()
        .concat();
    assert_eq!(
        found,
        format!(
            "{kept}[Showing the first 14 matches of more; narrow the path, glob or pattern to see the rest.]\n"
        )
    );
    let listed = run(&tools, ReadTool::List, json!({"path": "dir"})).unwrap();
    let (entries, note) = listed.split_at(listed.rfind('[').unwrap());
    assert_eq!(entries.lines().count(), 147);
    assert!(entries.ends_with(&format!("146{}\n", "n".repeat(200))));
    assert_eq!(
        note,
        "[Showing the first 147 entries of more; use glob with a pattern here to find the others.]\n"
    );
    // A read keeps its own, larger bound.
    let read = run(&tools, ReadTool::Read, json!({"path": "big.txt"})).unwrap();
    assert!(read.len() > 50_000, "{}", read.len());
}
