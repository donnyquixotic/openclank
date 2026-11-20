use std::fs;

use super::*;
use crate::scratch::Scratch;

fn exclusions(root: &Path, patterns: &[&str]) -> Exclusions {
    let mut exclusions = Exclusions::default();
    let patterns: Vec<String> = patterns.iter().map(|&pattern| pattern.to_owned()).collect();
    exclusions.add(root, &patterns).unwrap();
    exclusions
}

#[test]
fn paths_resolve_against_the_workspace_and_say_whether_they_are_inside() {
    let root = Scratch::new();
    root.file("src/lib.rs", "");
    let workspace = Workspace::open(&root, &[]).unwrap();
    let inside = workspace.locate("src/lib.rs").unwrap();
    assert!(inside.inside());
    assert_eq!(
        inside.shown(),
        Path::new("src").join("lib.rs").display().to_string()
    );
    assert_eq!(inside.path(), root.join("src").join("lib.rs"));
    assert_eq!(workspace.locate(".").unwrap().shown(), ".");

    let created = workspace.locate("new/dir/file.txt").unwrap();
    assert!(created.inside());
    assert_eq!(
        created.path(),
        root.join("new").join("dir").join("file.txt")
    );

    let outside = workspace.locate("..").unwrap();
    assert!(!outside.inside());
    assert_eq!(outside.path(), root.parent().unwrap());
    let absolute = workspace
        .locate(root.parent().unwrap().to_str().unwrap())
        .unwrap();
    assert!(!absolute.inside());
    assert_eq!(
        absolute.shown(),
        root.parent().unwrap().display().to_string()
    );
}

#[test]
fn the_sessions_temp_directory_is_inside_and_shown_absolute() {
    let root = Scratch::new();
    root.file("work/src/lib.rs", "");
    root.file("temp/notes.txt", "");
    let mut workspace = Workspace::open(&root.join("work"), &[]).unwrap();
    workspace.add_temp(&root.join("temp")).unwrap();
    let temp = root.join("temp").join("notes.txt");
    let located = workspace.locate(temp.to_str().unwrap()).unwrap();
    assert!(located.inside());
    assert_eq!(located.shown(), temp.display().to_string());
    assert!(!workspace.locate("..").unwrap().inside());
    assert!(!workspace.locate("../tempest").unwrap().inside());
}

#[test]
fn exclusions_match_built_in_names_and_configured_patterns() {
    let root = Scratch::new();
    let workspace = Workspace::open(&root, &[]).unwrap();
    let configured = exclusions(&root, &["config/secrets/**"]);
    for path in [
        ".env",
        "app/.env.local",
        "certs/tls.key",
        "config/secrets/db.toml",
    ] {
        let location = workspace.locate(path).unwrap();
        assert!(workspace.is_excluded(&location, &configured), "{path}");
    }
    for path in [".env.example", "src/main.rs", "config/app.toml"] {
        let location = workspace.locate(path).unwrap();
        assert!(!workspace.is_excluded(&location, &configured), "{path}");
    }
}

#[test]
fn git_metadata_project_config_and_own_directories_are_protected() {
    let root = Scratch::new();
    let own = root.join("own-data");
    fs::create_dir(&own).unwrap();
    let workspace = Workspace::open(&root, std::slice::from_ref(&own)).unwrap();
    for path in [
        ".git/config",
        "sub/.git/hooks/pre-commit",
        ".oclank/config.toml",
        "own-data/sessions/x",
    ] {
        let location = workspace.locate(path).unwrap();
        assert!(workspace.is_protected(&location), "{path}");
    }
    for path in [".gitignore", ".oclank/skills/a/SKILL.md", "src/config.toml"] {
        let location = workspace.locate(path).unwrap();
        assert!(!workspace.is_protected(&location), "{path}");
    }
}

#[test]
fn the_repository_is_found_above_the_workspace() {
    let root = Scratch::new();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("crates/core")).unwrap();
    let workspace = Workspace::open(&root.join("crates/core"), &[]).unwrap();
    assert_eq!(workspace.git_root(), Some(root.as_ref()));
    assert!(
        Workspace::open(&root.join("crates"), &[])
            .unwrap()
            .git_root()
            .is_some()
    );
}

#[test]
fn a_linked_worktree_is_the_root_of_its_repository() {
    let root = Scratch::new();
    root.file(
        "feature/.git",
        "gitdir: /elsewhere/.git/worktrees/feature\n",
    );
    fs::create_dir_all(root.join("feature/src")).unwrap();
    let workspace = Workspace::open(&root.join("feature/src"), &[]).unwrap();
    assert_eq!(workspace.git_root(), Some(root.join("feature").as_path()));
    assert_eq!(workspace.unreadable_git(), None);
}

#[test]
fn starting_inside_an_excluded_directory_keeps_it_excluded() {
    let root = Scratch::new();
    root.file(".ssh/config", "");
    root.file("private/credentials.txt", "");
    let configured = exclusions(&root, &["private/**"]);
    for (start, path) in [(".ssh", "config"), ("private", "credentials.txt")] {
        let workspace = Workspace::open(&root.join(start), &[]).unwrap();
        let location = workspace.locate(path).unwrap();
        assert!(
            workspace.is_excluded(&location, &configured),
            "{start}/{path}"
        );
    }
}

#[test]
fn the_branch_is_read_from_head_in_a_repository_and_a_linked_worktree() {
    let root = Scratch::new();
    root.file(".git/HEAD", "ref: refs/heads/feat/status\n");
    assert_eq!(branch(&root).as_deref(), Some("feat/status"));

    root.file(".git/HEAD", "0123456789abcdef0123456789abcdef01234567\n");
    assert_eq!(branch(&root).as_deref(), Some("0123456"));

    let linked = Scratch::new();
    linked.file(
        ".git",
        &format!("gitdir: {}\n", root.join(".git").display()),
    );
    root.file(".git/HEAD", "ref: refs/heads/main\n");
    assert_eq!(branch(&linked).as_deref(), Some("main"));

    let relative = Scratch::new();
    relative.file("store/HEAD", "ref: refs/heads/topic\n");
    relative.file(".git", "gitdir: store\n");
    assert_eq!(branch(&relative).as_deref(), Some("topic"));
}

#[test]
fn no_branch_is_read_outside_git_or_from_a_head_that_isnt_one() {
    let root = Scratch::new();
    assert_eq!(branch(&root), None);
    root.file(".git/HEAD", "not a head\n");
    assert_eq!(branch(&root), None);
    root.file(".git/HEAD", &"x".repeat(5000));
    assert_eq!(branch(&root), None);
}

#[test]
fn a_head_that_isnt_a_regular_file_is_not_read() {
    let root = Scratch::new();
    fs::create_dir_all(root.join(".git/HEAD")).unwrap();
    assert_eq!(branch(&root), None);
}
