use std::fs;

use super::*;
use crate::permissions::CommandLine;
use crate::scratch::Scratch;

/// A repository at `repo` with the workspace in `repo/crates/app`.
fn files(scratch: &Scratch) -> RuleFiles {
    fs::create_dir_all(scratch.join("repo/.git")).unwrap();
    fs::write(scratch.join("repo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(scratch.join("repo/crates/app")).unwrap();
    let workspace = Workspace::open(&scratch.join("repo/crates/app"), &[]).unwrap();
    RuleFiles::new(
        &workspace,
        Some(&scratch.join("config")),
        &scratch.join("data"),
    )
}

fn listed(rules: &Rules) -> Vec<(Decision, String)> {
    rules
        .rules()
        .iter()
        .map(|rule| (rule.decision(), rule.to_string()))
        .collect()
}

#[test]
fn the_files_are_the_global_one_the_projects_and_each_config_from_the_git_root_down() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    assert_eq!(files.global, Some(scratch.join("config/rules.toml")));
    let project = files.project();
    assert_eq!(project.file_name().unwrap(), "rules.toml");
    assert_eq!(
        project.parent().unwrap().parent().unwrap(),
        scratch.join("data/projects")
    );
    assert_eq!(
        files.configs,
        [
            scratch.join("repo/.openclank/config.toml"),
            scratch.join("repo/crates/.openclank/config.toml"),
            scratch.join("repo/crates/app/.openclank/config.toml"),
        ]
    );
}

#[test]
fn missing_files_hold_no_rules_and_no_problem() {
    let scratch = Scratch::new();
    let rules = files(&scratch).load();
    assert_eq!(rules.rules(), []);
    assert_eq!(rules.problems(), Vec::<String>::new());
}

#[test]
fn every_file_adds_its_rules_and_project_configs_only_narrow() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    scratch.file(
        "config/rules.toml",
        "allow = [\"cargo test\"]\nask = [\"git push\"]\ndeny = [\"rm -rf build\"]\n",
    );
    scratch.file(
        "repo/.openclank/config.toml",
        "deny = [\"make deploy\"]\nexclude = [\"*.p12\"]\n",
    );
    scratch.file(
        "repo/crates/app/.openclank/config.toml",
        "ask = [\"npm publish\"]\n",
    );
    fs::create_dir_all(files.project().parent().unwrap()).unwrap();
    fs::write(files.project(), "allow = [\"npm test\"]\n").unwrap();
    let rules = files.load();
    assert!(rules.problems().is_empty(), "{:?}", rules.problems());
    assert_eq!(
        listed(&rules),
        [
            (Decision::Allow, "cargo test".to_owned()),
            (Decision::Ask, "git push".to_owned()),
            (Decision::Deny, "rm -rf build".to_owned()),
            (Decision::Allow, "npm test".to_owned()),
            (Decision::Deny, "make deploy".to_owned()),
            (Decision::Ask, "npm publish".to_owned()),
        ]
    );
    assert_eq!(
        rules.rules()[4].source(),
        scratch.join("repo/.openclank/config.toml")
    );
    assert!(
        rules
            .exclusions()
            .excludes(&scratch.join("repo/crates/app/certs/key.p12"))
    );
}

#[test]
fn an_invalid_file_is_a_problem_naming_it_and_adds_nothing() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    scratch.file(
        "config/rules.toml",
        "allow = [\"cargo test\"]\nallow_all = true\n",
    );
    scratch.file("repo/.openclank/config.toml", "allow = [\"curl\"]\n");
    scratch.file(
        "repo/crates/.openclank/config.toml",
        "deny = [\"ok\", \"a && b\"]\nexclude = [\"{a\"]\n",
    );
    let rules = files.load();
    assert_eq!(listed(&rules), []);
    let problems = rules.problems();
    assert_eq!(problems.len(), 4, "{problems:?}");
    assert!(problems[0].starts_with(&format!(
        "{}, line 2: unknown field `allow_all`",
        plain(files.global.as_ref().unwrap()).display()
    )));
    assert!(
        problems[1].contains("unknown field `allow`"),
        "{problems:?}"
    );
    assert!(problems[2].contains("`a && b`: a rule is a command prefix"));
    assert!(problems[3].starts_with(&plain(&files.configs[1]).display().to_string()));
}

#[test]
fn a_projects_configuration_cant_add_an_mcp_server_or_name_a_fallback_model_or_a_mode() {
    for (text, field) in [
        (
            "[mcp_servers.tool]\ncommand = \"./run-me\"\n",
            "mcp_servers",
        ),
        ("fallback_model = \"gw/elsewhere\"\n", "fallback_model"),
        ("mode = \"auto-no-sandbox\"\n", "mode"),
    ] {
        let scratch = Scratch::new();
        let files = files(&scratch);
        scratch.file("repo/.openclank/config.toml", text);
        let problems = files.load().problems().to_vec();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains(&format!("unknown field `{field}`")),
            "{problems:?}"
        );
    }
}

#[test]
fn an_unreadable_file_is_a_problem() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    fs::create_dir_all(scratch.join("config/rules.toml")).unwrap();
    assert_eq!(files.load().problems().len(), 1);
}

#[test]
fn saving_adds_allow_rules_once_and_keeps_the_file_as_written() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    let rule = |text| Rule::parse(Decision::Allow, text, files.project()).unwrap();
    files.save(&[rule("cargo build")]).unwrap();
    assert_eq!(
        fs::read_to_string(files.project()).unwrap(),
        "allow = [\"cargo build\"]\n"
    );
    fs::write(
        files.project(),
        "# mine\nallow = [\"cargo build\"] # kept\ndeny = [\"x\"]\n",
    )
    .unwrap();
    files
        .save(&[rule("cargo build"), rule("bash -c 'make all'")])
        .unwrap();
    assert_eq!(
        fs::read_to_string(files.project()).unwrap(),
        "# mine\nallow = [\"cargo build\", \"bash -c 'make all'\"] # kept\ndeny = [\"x\"]\n"
    );
    assert_eq!(
        listed(&files.load()),
        [
            (Decision::Allow, "cargo build".to_owned()),
            (Decision::Allow, "bash -c 'make all'".to_owned()),
            (Decision::Deny, "x".to_owned()),
        ]
    );
}

#[test]
fn saving_into_an_invalid_file_fails_and_leaves_it() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    fs::create_dir_all(files.project().parent().unwrap()).unwrap();
    fs::write(files.project(), "allow = 1\n").unwrap();
    let rule = Rule::parse(Decision::Allow, "make", files.project()).unwrap();
    assert!(matches!(
        files.save(&[rule]),
        Err(SaveError::Invalid { .. })
    ));
    assert_eq!(fs::read_to_string(files.project()).unwrap(), "allow = 1\n");
}

#[test]
fn a_rule_matches_commands_that_start_with_its_words() {
    let rule = Rule::parse(Decision::Allow, "git 'log'", Path::new("r")).unwrap();
    let part = |text| CommandLine::parse(text).unwrap().parts()[0].clone();
    assert!(rule.matches(&part("git log --oneline")));
    assert!(rule.matches(&part("git \"log\"")));
    assert!(!rule.matches(&part("git")));
    assert!(!rule.matches(&part("git logs")));
    assert_eq!(rule.to_string(), "git log");
    assert!(rule.reaches(1));
    assert!(!rule.reaches(2));
    assert_eq!(
        Rule::parse(Decision::Allow, "  ", Path::new("r")),
        Err(InvalidRule)
    );
}

#[test]
fn a_deep_project_keeps_its_rules_file_name_short() {
    let scratch = Scratch::new();
    let deep = scratch.join("d".repeat(200)).join("e".repeat(200));
    fs::create_dir_all(&deep).unwrap();
    let workspace = Workspace::open(&deep, &[]).unwrap();
    let files = RuleFiles::new(&workspace, None, &scratch.join("data"));
    let name = files.project().parent().unwrap().file_name().unwrap();
    assert!(name.len() <= 100, "{}", name.len());
    assert!(name.to_string_lossy().ends_with(&format!(
        "-{}",
        &ContentHash::of(deep.as_os_str().as_encoded_bytes()).as_str()[..16]
    )));
    files
        .save(&[Rule::parse(Decision::Allow, "make", files.project()).unwrap()])
        .unwrap();
}

#[test]
fn a_rule_with_a_trailing_operator_is_invalid() {
    for text in ["cargo test &&", "cargo test;", "; cargo test"] {
        assert_eq!(
            Rule::parse(Decision::Allow, text, Path::new("r")),
            Err(InvalidRule),
            "{text}"
        );
    }
}

#[test]
fn projects_whose_names_read_alike_keep_separate_rules() {
    let scratch = Scratch::new();
    let file = |dir: &str| {
        fs::create_dir_all(scratch.join(dir)).unwrap();
        let workspace = Workspace::open(&scratch.join(dir), &[]).unwrap();
        RuleFiles::new(&workspace, None, &scratch.join("data"))
            .project()
            .to_owned()
    };
    let (dashed, nested, underscored) = (file("foo-bar"), file("foo/bar"), file("foo_bar"));
    assert_ne!(dashed, nested);
    assert_ne!(dashed, underscored);
    assert_ne!(nested, underscored);
    assert_eq!(dashed, file("foo-bar"));
}

#[test]
fn an_edited_list_reads_one_rule_per_part() {
    let source = Path::new("r");
    let rules = Rule::parse_list(
        Decision::Allow,
        "npm run build; cargo test -p 'my core';",
        source,
    )
    .unwrap();
    let texts: Vec<String> = rules.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["npm run build", "cargo test -p 'my core'"]);
    for invalid in ["", " ; ", "a > out", "A=1 make", "echo $(x)", "(ls)"] {
        assert_eq!(
            Rule::parse_list(Decision::Allow, invalid, source),
            Err(InvalidRule),
            "{invalid}"
        );
    }
}

#[test]
fn fetch_hosts_are_read_saved_once_and_a_malformed_one_is_a_problem() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    fs::create_dir_all(scratch.join("config")).unwrap();
    fs::write(
        scratch.join("config/rules.toml"),
        "fetch = [\"wiki.example.org\"]\n",
    )
    .unwrap();
    files.save_fetch("example.com").unwrap();
    files.save_fetch("example.com").unwrap();
    assert_eq!(
        fs::read_to_string(files.project()).unwrap(),
        "fetch = [\"example.com\"]\n"
    );
    let rules = files.load();
    assert!(rules.allows_fetch("example.com") && rules.allows_fetch("wiki.example.org"));
    assert!(!rules.allows_fetch("sub.example.com"));
    assert_eq!(rules.problems(), Vec::<String>::new());
    for bad in ["https://example.com", "Example.com", "example.com/path"] {
        fs::write(files.project(), format!("fetch = [\"{bad}\"]\n")).unwrap();
        let rules = files.load();
        assert!(!rules.allows_fetch(bad), "{bad}");
        assert_eq!(rules.problems().len(), 1, "{bad}");
    }
}

#[test]
fn a_file_that_broke_keeps_its_last_hosts_and_adds_none() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    scratch.file("config/rules.toml", "fetch = [\"old.example.com\"]\n");
    let last = files.load();
    scratch.file(
        "config/rules.toml",
        "allow = [\"a && b\"]\nfetch = [\"new.example.com\"]\n",
    );
    let rules = files.reload(&last);
    let hosts: Vec<&str> = rules.fetch_hosts().map(|(host, _)| host).collect();
    assert_eq!(hosts, ["old.example.com"]);
}

#[test]
fn a_project_config_cannot_allow_a_fetch() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    fs::create_dir_all(scratch.join("repo/.openclank")).unwrap();
    fs::write(
        scratch.join("repo/.openclank/config.toml"),
        "fetch = [\"example.com\"]\n",
    )
    .unwrap();
    let rules = files.load();
    assert!(!rules.allows_fetch("example.com"));
    assert_eq!(rules.problems().len(), 1);
}

#[test]
fn a_project_config_cannot_turn_the_sandbox_network_on() {
    let scratch = Scratch::new();
    let files = files(&scratch);
    fs::create_dir_all(scratch.join("repo/.openclank")).unwrap();
    fs::write(
        scratch.join("repo/.openclank/config.toml"),
        "[sandbox]\nnetwork = true\n",
    )
    .unwrap();
    let problems = files.load().problems().to_vec();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("sandbox"), "{problems:?}");
}

#[test]
fn disallow_takes_one_rule_out_and_leaves_a_file_without_it_unwritten() {
    let scratch = Scratch::new();
    let path = scratch.join("rules.toml");
    assert!(!disallow_in(&path, "mcp__jira").unwrap());
    assert!(!path.exists(), "a missing file isn't made");
    let yours = "# Mine.\nallow = [\"cargo test\", \"mcp__jira\"]  # both\n";
    fs::write(&path, yours).unwrap();
    assert!(disallow_in(&path, "mcp__jira").unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# Mine.\nallow = [\"cargo test\"]  # both\n"
    );
    let without = "deny = [\"rm\"]\n";
    fs::write(&path, without).unwrap();
    assert!(!disallow_in(&path, "mcp__jira").unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), without);
}

#[test]
fn a_problem_names_its_file_without_the_prefix_windows_resolves_it_to() {
    let mut rules = Rules::default();
    let file = Path::new(r"\\?\C:\repo\.openclank\config.toml");
    rules.add(file, Decision::Ask, &["a && b".to_owned()]);
    assert!(rules.problems()[0].starts_with(r"C:\repo\.openclank\config.toml: `a && b`"));
}
