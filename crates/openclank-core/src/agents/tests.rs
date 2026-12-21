use super::*;
use crate::scratch::Scratch;

fn agent(fields: &str, body: &str) -> String {
    format!("---\n{fields}\n---\n{body}")
}

fn redactor() -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_key("sk-secret").unwrap();
    redactor
}

/// A user agents directory and a project under one scratch directory, with
/// `files` written there and `sk-secret` as a key.
fn found(files: &[(&str, &str)]) -> (Scratch, Agents, Vec<String>) {
    let scratch = Scratch::new();
    fs::create_dir_all(scratch.join("project")).unwrap();
    for (path, text) in files {
        scratch.file(path, text);
    }
    let (agents, problems) = discover(&scratch, &Exclusions::default());
    (scratch, agents, problems)
}

fn discover(scratch: &Scratch, exclusions: &Exclusions) -> (Agents, Vec<String>) {
    let folders = Folders {
        skills: None,
        agents: Some(scratch.join("user")),
        home: None,
        project: scratch.join("project"),
        reserved: &[],
    };
    Agents::discover(&folders, exclusions, &redactor())
}

#[test]
fn the_built_in_readers_lack_the_edit_tools_the_worker_has_every_one_and_all_run_on_the_session_model()
 {
    let (_scratch, agents, problems) = found(&[]);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(agents.names(), "explorer, reviewer, worker");
    let worker = agents.get("worker").unwrap();
    assert_eq!(worker.tools, AgentTools::All, "every tool but delegate");
    assert_eq!(worker.model, AgentModel::Unset);
    for name in ["explorer", "reviewer"] {
        let agent = agents.get(name).unwrap();
        let tools = &agent.tools;
        assert!(!tools.offer("edit") && !tools.offer("write"));
        assert!(tools.offer("shell") && tools.offer("read") && tools.offer("mcp__docs__find"));
        assert_eq!(agent.model, AgentModel::Unset);
        assert_eq!(agent.path, None);
    }
    insta::assert_snapshot!(
        BUILT_IN
            .iter()
            .map(|(name, description, prompt, _)| format!("{name}: {description}\n{prompt}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn agents_come_from_both_directories_and_the_project_wins_a_shared_name() {
    let (scratch, agents, problems) = found(&[
        (
            "user/fixer.md",
            &agent("name: fixer\ndescription: Yours.", "your prompt"),
        ),
        (
            "project/.openclank/agents/fixer.md",
            &agent("name: fixer\ndescription: The project's.", "theirs"),
        ),
        (
            "project/.openclank/agents/docs.md",
            &agent("name: docs\ndescription: Writes docs.", "docs prompt"),
        ),
        ("project/.openclank/agents/notes.txt", "not an agent"),
    ]);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(agents.names(), "docs, explorer, fixer, reviewer, worker");
    let fixer = agents.get("fixer").unwrap();
    assert_eq!(fixer.description, "The project's.");
    assert_eq!(fixer.prompt, "theirs");
    assert_eq!(
        fixer.tools,
        AgentTools::All,
        "without tools it gets every one"
    );
    assert_eq!(
        fixer.path.as_deref(),
        Some(&*scratch.join("project/.openclank/agents/fixer.md"))
    );
    assert_eq!(
        agents.listing(),
        "- docs: Writes docs.\n- explorer: Searches and reads the repository to answer a question about it, without changing files.\n- fixer: The project's.\n- reviewer: Reviews the current changes, or the ones the task names, and reports what it finds, without changing files.\n- worker: Implements a task: changes the files, builds and tests, and reports what it changed.\n"
    );
}

#[test]
fn a_file_named_like_a_built_in_replaces_it_with_its_own_tools_and_model() {
    let (_scratch, agents, _) = found(&[(
        "project/.openclank/agents/reviewer.md",
        &agent(
            "name: reviewer\ndescription: Strict.\ntools: Read, GREP, edit\nmodel: other/strict",
            "be strict",
        ),
    )]);
    let reviewer = agents.get("reviewer").unwrap();
    assert_eq!(
        reviewer.tools,
        AgentTools::Only {
            built_in: vec!["read", "grep", "edit"],
            mcp: Vec::new(),
        }
    );
    assert_eq!(reviewer.model, AgentModel::Named("other/strict".to_owned()));
    assert_eq!(reviewer.prompt, "be strict");
}

#[test]
fn tools_may_list_mcp_entries_unknown_names_are_dropped_and_said_and_other_fields_ignored() {
    let (_scratch, agents, problems) = found(&[(
        "user/a.md",
        &agent(
            "name: a\ndescription: A.\ntools: [Read, Bash, web_fetch, mcp__github__search_issues, mcp__context7, mcp__docs__*, mcp__docs, mcp__context7, mcp__, mcp__*, mcp__docs__find__*]\nmodel: inherit\npermissionMode: bypassPermissions",
            "",
        ),
    )]);
    let a = agents.get("a").unwrap();
    assert_eq!(
        a.tools,
        AgentTools::Only {
            built_in: vec!["read", "web_fetch"],
            mcp: vec![
                "mcp__github__search_issues".to_owned(),
                "mcp__context7".to_owned(),
                "mcp__docs".to_owned(),
            ],
        }
    );
    assert_eq!(a.model, AgentModel::Inherit);
    assert_eq!(problems.len(), 4, "{problems:?}");
    for (problem, name) in problems
        .iter()
        .zip(["Bash", "mcp__", "mcp__*", "mcp__docs__find__*"])
    {
        assert!(
            problem.contains("the agent a in") && problem.contains(&format!("no tool {name} ")),
            "{problem}"
        );
    }
}

#[test]
fn an_mcp_entry_offers_that_tool_exactly_or_every_tool_of_its_server() {
    let tools = AgentTools::Only {
        built_in: vec!["read"],
        mcp: vec!["mcp__github__search".to_owned(), "mcp__docs".to_owned()],
    };
    for (name, offered) in [
        ("read", true),
        ("grep", false),
        ("mcp__github__search", true),
        ("mcp__GITHUB__search", false),
        ("mcp__github__search__delete", false),
        ("mcp__github__delete", false),
        ("mcp__docs__find", true),
        ("mcp__docs___private", true),
        ("mcp__docsearch__find", false),
        ("mcp__DOCS__find", false),
    ] {
        assert_eq!(tools.offer(name), offered, "{name}");
    }
}

#[test]
fn a_file_without_a_name_or_description_or_too_large_is_left_out_and_said() {
    let large = agent("name: big\ndescription: Big.", &"x".repeat(101 * 1024));
    let (_scratch, agents, problems) = found(&[
        ("user/nameless.md", &agent("description: No name.", "")),
        ("user/vague.md", &agent("name: vague", "")),
        ("user/big.md", &large),
        ("user/plain.md", "no frontmatter"),
    ]);
    assert_eq!(agents.names(), "explorer, reviewer, worker");
    assert_eq!(problems.len(), 4, "{problems:?}");
    for (file, why) in [
        ("big.md", "passes 100 KiB"),
        ("nameless.md", "has no name"),
        ("plain.md", "no frontmatter"),
        ("vague.md", "has no description"),
    ] {
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(file) && problem.contains(why)),
            "{file}: {problems:?}"
        );
    }
}

#[test]
fn a_file_excluded_as_a_secret_is_left_out_and_keys_are_redacted() {
    let scratch = Scratch::new();
    fs::create_dir_all(scratch.join("project")).unwrap();
    scratch.file(
        "user/keyed.md",
        &agent("name: keyed\ndescription: Uses sk-secret.", "use sk-secret"),
    );
    scratch.file(
        "user/hidden.md",
        &agent("name: hidden\ndescription: H.", ""),
    );
    let mut exclusions = Exclusions::default();
    exclusions
        .add(&scratch.join("user"), &["hidden.md".to_owned()])
        .unwrap();
    let (agents, problems) = discover(&scratch, &exclusions);
    assert!(agents.get("hidden").is_none());
    assert!(problems[0].contains("excluded as a secret"), "{problems:?}");
    let keyed = agents.get("keyed").unwrap();
    assert!(!keyed.description.contains("sk-secret") && !keyed.prompt.contains("sk-secret"));
}

#[test]
fn a_delegation_reads_the_file_again_and_says_why_it_can_no_longer_be_used() {
    let (scratch, agents, _) = found(&[(
        "user/fixer.md",
        &agent("name: fixer\ndescription: F.", "first"),
    )]);
    let current = |agents: &Agents| agents.current("fixer", &Exclusions::default(), &redactor());
    scratch.file(
        "user/fixer.md",
        &agent("name: fixer\ndescription: F.", "second"),
    );
    assert_eq!(current(&agents).unwrap().unwrap().prompt, "second");
    scratch.file("user/fixer.md", "no frontmatter now");
    let problem = current(&agents).unwrap().unwrap_err();
    assert!(
        problem.contains("fixer.md") && problem.contains("no frontmatter"),
        "{problem}"
    );
    scratch.file("user/fixer.md", &agent("name: other\ndescription: F.", ""));
    assert!(
        current(&agents)
            .unwrap()
            .unwrap_err()
            .contains("no longer names it fixer")
    );
    assert!(
        agents
            .current("unknown", &Exclusions::default(), &redactor())
            .is_none()
    );
    assert_eq!(
        agents
            .current("explorer", &Exclusions::default(), &redactor())
            .unwrap()
            .unwrap(),
        *agents.get("explorer").unwrap()
    );
}
