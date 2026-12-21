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

use openclank_core::permissions::Exclusions;
use openclank_core::record::{JsonObject, SessionId};
use openclank_core::tools::{FileTools, ReadCall, ReadFailure, ReadTool, Stop, WriteTool};
use openclank_core::workspace::Workspace;
use tokio_util::sync::CancellationToken;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("openclank-file-tools-{}", SessionId::generate()));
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

fn skills_of(user: &Path, project: &Path) -> (openclank_core::skills::Skills, Vec<String>) {
    skills_excluding(user, project, &Exclusions::default())
}

fn skills_excluding(
    user: &Path,
    project: &Path,
    exclusions: &Exclusions,
) -> (openclank_core::skills::Skills, Vec<String>) {
    use openclank_core::redact::Redactor;
    use openclank_core::skills::{Folders, Skills};
    let folders = Folders {
        skills: Some(user.to_owned()),
        agents: None,
        home: None,
        project: project.to_owned(),
        reserved: &[],
    };
    Skills::discover(&folders, exclusions, &Redactor::new())
}

fn write_skill(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: x\n---\n"),
    )
    .unwrap();
}

#[test]
fn project_skills_that_lead_outside_the_project_are_left_out_and_unlock_nothing() {
    for dir in [".openclank", ".agents"] {
        let (root, outside) = (Scratch::new(), Scratch::new());
        let project = root.0.join("project");
        let skills_dir = project.join(dir).join("skills");
        write_skill(&outside.0.join("away"), "away");
        fs::create_dir_all(project.join(dir)).unwrap();
        symlink(&outside.0, &skills_dir).unwrap();
        let (skills, problems) = skills_of(&root.0.join("none"), &project);
        assert_eq!(skills.get("away"), None);
        assert!(!skills.holds(&outside.0.join("away/SKILL.md")));
        assert!(
            problems[0].ends_with("the directory leads outside the project"),
            "{dir}: {problems:?}"
        );

        fs::remove_file(&skills_dir).unwrap();
        fs::create_dir_all(&skills_dir).unwrap();
        symlink(outside.0.join("away"), skills_dir.join("away")).unwrap();
        let (skills, problems) = skills_of(&root.0.join("none"), &project);
        assert_eq!(skills.get("away"), None);
        assert!(
            problems[0].ends_with("it leads outside the project"),
            "{dir}: {problems:?}"
        );
    }
}

#[test]
fn a_skill_linked_to_an_excluded_file_or_in_an_unreadable_directory_is_left_out() {
    use std::os::unix::fs::PermissionsExt;
    let root = Scratch::new();
    write_skill(&root.0.join("vault.key"), "vault");
    fs::create_dir_all(root.0.join("user")).unwrap();
    symlink(root.0.join("vault.key"), root.0.join("user/vault")).unwrap();
    let (skills, problems) = skills_of(&root.0.join("user"), &root.0.join("project"));
    assert_eq!(skills.get("vault"), None);
    assert!(
        problems[0].ends_with("its SKILL.md is excluded as a secret"),
        "{problems:?}"
    );

    fs::set_permissions(root.0.join("user"), fs::Permissions::from_mode(0o000)).unwrap();
    let (_, problems) = skills_of(&root.0.join("user"), &root.0.join("project"));
    fs::set_permissions(root.0.join("user"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(problems[0].contains("the skills in"), "{problems:?}");
}

#[test]
fn a_linked_skill_reads_without_asking_where_its_link_leads() {
    let root = Scratch::new();
    write_skill(&root.0.join("shared/deploy"), "deploy");
    fs::create_dir_all(root.0.join("user")).unwrap();
    symlink(root.0.join("shared/deploy"), root.0.join("user/deploy")).unwrap();
    let (skills, problems) = skills_of(&root.0.join("user"), &root.0.join("project"));
    assert_eq!(problems, Vec::<String>::new());
    let path = &skills.get("deploy").unwrap().path;
    assert!(skills.holds(path));
    assert!(skills.holds(&root.0.join("shared/deploy/notes.md")));
    assert!(!skills.holds(&root.0.join("shared/other.md")));
}

#[test]
fn an_exclusion_on_the_project_skills_path_holds_when_the_directory_is_a_link() {
    let root = Scratch::new();
    let project = root.0.join("project");
    write_skill(&project.join("shared-skills/private"), "private");
    write_skill(&project.join("shared-skills/open"), "open");
    fs::create_dir_all(project.join(".openclank")).unwrap();
    symlink(
        project.join("shared-skills"),
        project.join(".openclank/skills"),
    )
    .unwrap();
    let mut exclusions = Exclusions::default();
    exclusions
        .add(&project, &[".openclank/skills/private/".to_owned()])
        .unwrap();
    let (skills, problems) = skills_excluding(&root.0.join("none"), &project, &exclusions);
    assert_eq!(skills.get("private"), None);
    assert!(skills.get("open").is_some());
    assert!(
        problems[0].ends_with("its SKILL.md is excluded as a secret"),
        "{problems:?}"
    );
}

#[test]
fn a_skill_file_linked_elsewhere_in_the_project_exempts_only_that_file() {
    let root = Scratch::new();
    let project = root.0.join("repo");
    fs::create_dir_all(project.join(".openclank/skills/helper")).unwrap();
    fs::write(
        project.join("instructions.md"),
        "---\nname: helper\ndescription: x\n---\n",
    )
    .unwrap();
    fs::write(project.join("sibling.txt"), "private").unwrap();
    symlink(
        project.join("instructions.md"),
        project.join(".openclank/skills/helper/SKILL.md"),
    )
    .unwrap();
    let (skills, problems) = skills_of(&root.0.join("none"), &project);
    assert_eq!(problems, Vec::<String>::new());
    assert!(skills.holds(&project.join("instructions.md")));
    assert!(skills.holds(&project.join(".openclank/skills/helper/notes.md")));
    assert!(!skills.holds(&project.join("sibling.txt")));
    // The model reads the file beside the skill's own files.
    let shown = project.join(".openclank/skills/helper/SKILL.md");
    assert_eq!(skills.get("helper").unwrap().path, shown);
    assert!(skills.listing().contains(&shown.display().to_string()));
}

#[test]
fn allow_asks_before_removing_a_link_to_a_file_the_session_created() {
    use std::collections::HashMap;

    use openclank_core::permissions::{Context, Decision, Rules, Written, decide};
    use openclank_core::record::PermissionMode;

    let root = Scratch::new();
    fs::write(root.0.join("scratch.txt"), "made").unwrap();
    symlink(root.0.join("scratch.txt"), root.0.join("link.txt")).unwrap();
    let workspace = Workspace::open(&root.0, &[]).unwrap();
    let created = HashMap::from([(root.0.join("scratch.txt"), Written::of(b"made"))]);
    let rules = Rules::default();
    let context = Context {
        mode: PermissionMode::Allow,
        rules: &rules,
        workspace: &workspace,
        project_rules: Path::new(""),
        locate: &|_| None,
        created: &created,
        shell: openclank_core::tools::command::Shell::Bash,
    };
    assert_eq!(decide("rm scratch.txt", &context).decision, Decision::Allow);
    assert_eq!(decide("rm link.txt", &context).decision, Decision::Ask);
}
