use std::fs;

use super::*;
use crate::permissions::CommandLine;
use crate::scratch::Scratch;

/// A repository at `repo` with the workspace in `repo/crates/app`.
fn files(scratch: &Scratch) -> RuleFiles {
    fs::create_dir_all(scratch.join("repo/.git")).unwrap();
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
    let key: String = scratch
        .join("repo")
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    assert_eq!(
        files.project(),
        scratch.join("data/projects").join(key).join("rules.toml")
    );
    assert_eq!(
        files.configs,
        [
            scratch.join("repo/.oclank/config.toml"),
            scratch.join("repo/crates/.oclank/config.toml"),
            scratch.join("repo/crates/app/.oclank/config.toml"),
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
        "repo/.oclank/config.toml",
        "deny = [\"make deploy\"]\nexclude = [\"*.p12\"]\n",
    );
    scratch.file(
        "repo/crates/app/.oclank/config.toml",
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
        scratch.join("repo/.oclank/config.toml")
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
    scratch.file("repo/.oclank/config.toml", "allow = [\"curl\"]\n");
    scratch.file(
        "repo/crates/.oclank/config.toml",
        "deny = [\"ok\", \"a && b\"]\nexclude = [\"{a\"]\n",
    );
    let rules = files.load();
    assert_eq!(listed(&rules), [(Decision::Deny, "ok".to_owned())]);
    let problems = rules.problems();
    assert_eq!(problems.len(), 4, "{problems:?}");
    assert!(problems[0].starts_with(&format!(
        "{}, line 2: unknown field `allow_all`",
        scratch.join("config/rules.toml").display()
    )));
    assert!(
        problems[1].contains("unknown field `allow`"),
        "{problems:?}"
    );
    assert!(problems[2].contains("`a && b`: a rule is a command prefix"));
    assert!(
        problems[3].starts_with(
            &scratch
                .join("repo/crates/.oclank/config.toml")
                .display()
                .to_string()
        )
    );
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
