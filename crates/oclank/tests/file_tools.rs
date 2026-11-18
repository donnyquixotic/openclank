//! The file tools against native objects the engine's portable tests cannot
//! create: named pipes and symbolic links.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap` apply to the helpers too.
#![cfg(test)]
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oclank_core::permissions::Exclusions;
use oclank_core::record::{JsonObject, SessionId};
use oclank_core::tools::{FileTools, ReadCall, ReadFailure, ReadTool, Stop, WriteTool};
use oclank_core::workspace::Workspace;
use tokio_util::sync::CancellationToken;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("oclank-file-tools-{}", SessionId::generate()));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tools(root: &Path) -> FileTools {
    let workspace = Workspace::open(root, &[]).unwrap();
    FileTools::new(workspace, None, &Exclusions::default(), Arc::default())
}

fn args(text: &str) -> JsonObject {
    serde_json::from_str(text).unwrap()
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
}

#[test]
fn a_named_pipe_is_refused_without_waiting_for_a_writer() {
    let root = Scratch::new();
    nix::unistd::mkfifo(&root.0.join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    let tools = tools(&root.0);
    let location = tools.workspace().locate("pipe").unwrap();
    let ReadCall::Read(read) = ReadTool::Read
        .validate(&args(r#"{"path":"pipe"}"#))
        .unwrap()
    else {
        unreachable!()
    };
    assert!(matches!(
        tools.read(&read, &location, &Exclusions::default(), &stop()),
        Err(ReadFailure::Failed(_))
    ));
    let write = WriteTool::Write
        .validate(&args(r#"{"path":"pipe","content":"x"}"#))
        .unwrap();
    assert!(tools.prepare(&write, &location).is_err());
}

#[test]
fn guidance_links_to_excluded_or_outside_files_are_not_loaded() {
    let root = Scratch::new();
    let outside = Scratch::new();
    fs::create_dir(root.0.join(".git")).unwrap();
    fs::write(root.0.join(".env"), "SECRET=1\n").unwrap();
    fs::write(outside.0.join("notes.md"), "outside text\n").unwrap();
    symlink(root.0.join(".env"), root.0.join("AGENTS.md")).unwrap();
    fs::create_dir_all(root.0.join("src")).unwrap();
    symlink(outside.0.join("notes.md"), root.0.join("src/AGENTS.md")).unwrap();
    fs::write(root.0.join("src/lib.rs"), "fn f() {}\n").unwrap();
    let tools = tools(&root.0);
    assert!(!tools.guidance().contains("SECRET"), "{}", tools.guidance());
    let location = tools.workspace().locate("src/lib.rs").unwrap();
    let ReadCall::Read(read) = ReadTool::Read
        .validate(&args(r#"{"path":"src/lib.rs"}"#))
        .unwrap()
    else {
        unreachable!()
    };
    let shown = tools
        .read(&read, &location, &Exclusions::default(), &stop())
        .unwrap();
    assert!(!shown.contains("outside text"), "{shown}");
}

#[test]
fn an_excluded_guidance_name_stays_excluded_when_it_links_to_an_allowed_file() {
    let root = Scratch::new();
    fs::create_dir(root.0.join(".git")).unwrap();
    fs::write(root.0.join("instructions.txt"), "linked rules\n").unwrap();
    symlink(root.0.join("instructions.txt"), root.0.join("AGENTS.md")).unwrap();
    let workspace = Workspace::open(&root.0, &[]).unwrap();
    let mut excluded = Exclusions::default();
    excluded.add(&root.0, &["AGENTS.md".to_owned()]).unwrap();
    let tools = FileTools::new(workspace, None, &excluded, Arc::default());
    assert!(
        !tools.guidance().contains("linked rules"),
        "{}",
        tools.guidance()
    );
}

#[test]
fn auto_edit_asks_before_removing_a_link_to_a_file_the_session_created() {
    use std::collections::HashMap;

    use oclank_core::permissions::{Context, Decision, Rules, Written, decide};
    use oclank_core::record::PermissionMode;

    let root = Scratch::new();
    fs::write(root.0.join("scratch.txt"), "made").unwrap();
    symlink(root.0.join("scratch.txt"), root.0.join("link.txt")).unwrap();
    let workspace = Workspace::open(&root.0, &[]).unwrap();
    let created = HashMap::from([(root.0.join("scratch.txt"), Written::of(b"made"))]);
    let rules = Rules::default();
    let context = Context {
        mode: PermissionMode::AutoEdit,
        rules: &rules,
        workspace: &workspace,
        project_rules: Path::new(""),
        locate: &|_| None,
        created: &created,
    };
    assert_eq!(decide("rm scratch.txt", &context).decision, Decision::Allow);
    assert_eq!(decide("rm link.txt", &context).decision, Decision::Ask);
}
