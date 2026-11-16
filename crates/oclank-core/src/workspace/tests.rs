use std::fs;

use super::*;
use crate::scratch::Scratch;

fn exclusions(patterns: &[&str]) -> SecretExclusions {
    SecretExclusions::new(patterns.iter().map(|pattern| pattern.parse().unwrap()))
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
fn a_missing_directory_followed_by_dot_dot_cannot_be_resolved() {
    let root = Scratch::new();
    let workspace = Workspace::open(&root, &[]).unwrap();
    assert!(workspace.locate("missing/../file").is_err());
}

#[test]
fn exclusions_match_built_in_names_and_configured_patterns() {
    let root = Scratch::new();
    let workspace = Workspace::open(&root, &[]).unwrap();
    let configured = exclusions(&["config/secrets/**"]);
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
    let git = workspace.git().unwrap();
    assert_eq!(git.root, *root);
    assert_eq!(git.git_dir, root.join(".git"));
    assert_eq!(git.common_dir, root.join(".git"));
    assert!(
        Workspace::open(&root.join("crates"), &[])
            .unwrap()
            .git()
            .is_some()
    );
}

#[test]
fn a_linked_worktree_names_its_metadata_and_the_shared_directory() {
    let root = Scratch::new();
    let common = root.join("main/.git");
    let private = common.join("worktrees/feature");
    fs::create_dir_all(&private).unwrap();
    fs::write(private.join("commondir"), "../..\n").unwrap();
    root.file("feature/.git", &format!("gitdir: {}\n", private.display()));
    let workspace = Workspace::open(&root.join("feature"), &[]).unwrap();
    let git = workspace.git().unwrap();
    assert_eq!(git.root, root.join("feature"));
    assert_eq!(git.git_dir, private);
    assert_eq!(git.common_dir, common);
}

#[test]
fn starting_inside_an_excluded_directory_keeps_it_excluded() {
    let root = Scratch::new();
    root.file(".ssh/config", "");
    root.file("private/credentials.txt", "");
    let configured = exclusions(&["private/**"]);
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
fn records_name_paths_from_the_top_of_the_working_tree() {
    let root = Scratch::new();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    let workspace = Workspace::open(&root.join("sub"), &[]).unwrap();
    let location = workspace.locate("new.txt").unwrap();
    assert_eq!(location.shown(), "new.txt");
    assert_eq!(
        workspace.recorded(&location),
        Path::new("sub").join("new.txt").display().to_string()
    );
}
