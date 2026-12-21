use std::fmt::Write as _;

use super::*;
use crate::agents::{Agents, TOOLS};
use crate::scratch::Scratch;

fn skill(name: &str, description: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
}

/// A user skills directory, a home folder and a project under one scratch
/// directory; `.env` files are excluded and `sk-secret`
/// is a key.
fn found(files: &[(&str, &str)]) -> (Scratch, Skills, Vec<String>) {
    let scratch = Scratch::new();
    for (path, text) in files {
        scratch.file(path, text);
    }
    let (skills, problems) = discover(&scratch);
    (scratch, skills, problems)
}

/// What `/name` sends, read again with `sk-secret` as a key.
fn invoke(skills: &Skills, text: &str) -> String {
    skills
        .invoked(text, &Exclusions::default(), &redactor())
        .unwrap()
        .unwrap()
        .text
}

fn redactor() -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_key("sk-secret").unwrap();
    redactor
}

fn discover(scratch: &Scratch) -> (Skills, Vec<String>) {
    let redactor = redactor();
    fs::create_dir_all(scratch.join("project")).unwrap();
    let folders = Folders {
        skills: Some(scratch.join("user")),
        agents: None,
        home: Some(scratch.join("home")),
        project: scratch.join("project"),
        reserved: &["model", "resume"],
    };
    Skills::discover(&folders, &Exclusions::default(), &redactor)
}

#[test]
fn skills_come_from_both_directories_and_yours_wins_a_shared_name() {
    let (scratch, skills, problems) = found(&[
        (
            "user/deploy/SKILL.md",
            &skill("deploy", "Yours.", "user body"),
        ),
        (
            "project/.openclank/skills/deploy/SKILL.md",
            &skill("deploy", "The project's.", ""),
        ),
        (
            "project/.openclank/skills/lint/SKILL.md",
            &skill("lint", "Runs the linters.", ""),
        ),
    ]);
    assert_eq!(problems, Vec::<String>::new());
    let deploy = skills.get("deploy").unwrap();
    assert_eq!(deploy.description, "Yours.");
    assert!(invoke(&skills, "/deploy").ends_with("user body"));
    assert!(
        skills.holds(
            &fs::canonicalize(scratch.join("user"))
                .unwrap()
                .join("deploy/notes.md")
        )
    );
    assert_eq!(
        skills.listing(),
        format!(
            "Skills: to use one, read its SKILL.md with the read tool and follow it. The user invokes one by typing /name.\n- deploy: Yours. ({})\n- lint: Runs the linters. ({})\n",
            deploy.path.display(),
            skills.get("lint").unwrap().path.display()
        )
    );
}

#[test]
fn the_shared_directories_hold_skills_too_and_each_place_prefers_its_own_directory() {
    let (scratch, skills, problems) = found(&[
        ("user/ship/SKILL.md", &skill("ship", "Yours.", "")),
        (
            "home/.agents/skills/ship/SKILL.md",
            &skill("ship", "Shared.", ""),
        ),
        (
            "home/.agents/skills/tidy/SKILL.md",
            &skill("tidy", "Shared, yours.", ""),
        ),
        (
            "project/.openclank/skills/tidy/SKILL.md",
            &skill("tidy", "The project's.", ""),
        ),
        (
            "project/.openclank/skills/lint/SKILL.md",
            &skill("lint", "The project's own.", ""),
        ),
        (
            "project/.agents/skills/lint/SKILL.md",
            &skill("lint", "Shared, the project's.", ""),
        ),
        (
            "project/.agents/skills/docs/SKILL.md",
            &skill("docs", "Shared, the project's.", ""),
        ),
    ]);
    assert_eq!(problems, Vec::<String>::new());
    let described = |name| skills.get(name).unwrap().description.as_str();
    assert_eq!(described("ship"), "Yours.");
    assert_eq!(described("tidy"), "Shared, yours.");
    assert_eq!(described("lint"), "The project's own.");
    assert_eq!(described("docs"), "Shared, the project's.");
    let shared = fs::canonicalize(scratch.join("project/.agents/skills")).unwrap();
    assert!(skills.holds(&shared.join("docs/notes.md")));
}

#[test]
fn the_name_defaults_to_the_directory_and_block_descriptions_are_read() {
    let (_scratch, skills, problems) = found(&[(
        "project/.openclank/skills/release-notes/SKILL.md",
        "---\ndescription: >\n  Drafts release notes\n  from the log.\nallowed-tools: Bash\n---\nbody",
    )]);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        skills.get("release-notes").unwrap().description,
        "Drafts release notes from the log.\n"
    );
}

#[test]
fn a_skill_that_cannot_be_offered_is_left_out_with_the_reason() {
    let (_scratch, skills, problems) = found(&[
        ("project/.openclank/skills/plain/SKILL.md", "no frontmatter"),
        (
            "project/.openclank/skills/quiet/SKILL.md",
            "---\nname: quiet\n---\n",
        ),
        (
            "project/.openclank/skills/bad/SKILL.md",
            &skill("Bad Name", "x", ""),
        ),
        (
            "project/.openclank/skills/model/SKILL.md",
            &skill("model", "x", ""),
        ),
        (
            "project/.openclank/skills/number/SKILL.md",
            "---\nname: 123\ndescription: x\n---\n",
        ),
        (
            "project/.openclank/skills/ok/SKILL.md",
            &skill("ok", "\"Quoted.\"", ""),
        ),
    ]);
    assert_eq!(skills.get("ok").unwrap().description, "Quoted.");
    assert_eq!(skills.listing().lines().count(), 2);
    let reasons: Vec<&str> = problems
        .iter()
        .map(|problem| problem.rsplit(": ").next().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "its name `Bad Name` is not 1 to 64 lowercase letters, digits and hyphens",
            "/model is a command of its own",
            "its name is not a string",
            "SKILL.md starts with no frontmatter",
            "it has no description",
        ]
    );
}

#[test]
fn invoking_a_skill_sends_its_text_with_the_arguments() {
    let (_scratch, skills, _) = found(&[
        (
            "project/.openclank/skills/fix/SKILL.md",
            &skill("fix", "x", "Fix $ARGUMENTS now.\n"),
        ),
        (
            "project/.openclank/skills/plan/SKILL.md",
            &skill("plan", "x", "Plan it.\n"),
        ),
    ]);
    let path = |name: &str| skills.get(name).unwrap().path.display().to_string();
    let text = invoke(&skills, "/fix the parser");
    assert_eq!(
        text,
        format!(
            "The user invoked the skill fix ({}):\n\nFix the parser now.",
            path("fix")
        )
    );
    let text = invoke(&skills, "/plan the parser");
    assert_eq!(
        text,
        format!(
            "The user invoked the skill plan ({}):\n\nPlan it.\n\nARGUMENTS: the parser",
            path("plan")
        )
    );
    assert_eq!(invoke(&skills, "/plan").lines().last(), Some("Plan it."));
    let none = Exclusions::default();
    assert!(skills.invoked("/other", &none, &Redactor::new()).is_none());
    assert!(skills.invoked("plan", &none, &Redactor::new()).is_none());
}

#[test]
fn no_skills_directory_means_no_skills() {
    let (_scratch, skills, problems) = found(&[]);
    assert_eq!(skills.listing(), "");
    assert_eq!(problems, Vec::<String>::new());
}

#[test]
fn an_excluded_or_oversized_skill_is_left_out_and_text_is_redacted_before_it_is_cut() {
    let near_cut = format!("{}sk-secret", "a".repeat(MAX_DESCRIPTION_CHARS - 6));
    let (_scratch, skills, problems) = found(&[
        ("user/vault.key/SKILL.md", &skill("vault", "x", "")),
        (
            "user/huge/SKILL.md",
            &skill(
                "huge",
                "x",
                &"y".repeat(usize::try_from(MAX_BYTES).unwrap()),
            ),
        ),
        (
            "user/keyed/SKILL.md",
            &skill("keyed", &near_cut, "use sk-secret"),
        ),
    ]);
    let reasons: Vec<&str> = problems
        .iter()
        .map(|problem| problem.rsplit(": ").next().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "SKILL.md passes 100 KiB",
            "its SKILL.md is excluded as a secret"
        ]
    );
    let keyed = skills.get("keyed").unwrap();
    let invoked = invoke(&skills, "/keyed");
    assert!(!invoked.contains("sk-secret"), "{invoked}");
    assert!(!keyed.description.contains("sk-secret"));
    assert!(!skills.listing().contains("sk-sec"), "{}", skills.listing());
}

#[test]
fn invoking_reads_the_skill_again_and_refuses_one_now_excluded_or_gone() {
    let (scratch, skills, _) = found(&[(
        "project/.openclank/skills/fix/SKILL.md",
        &skill("fix", "x", "Old text."),
    )]);
    scratch.file(
        "project/.openclank/skills/fix/SKILL.md",
        &skill("fix", "x", "New text."),
    );
    assert!(invoke(&skills, "/fix").ends_with("New text."));
    let mut excluded = Exclusions::default();
    excluded
        .add(
            &scratch.join("project"),
            &[".openclank/skills/fix/".to_owned()],
        )
        .unwrap();
    assert_eq!(
        skills.invoked("/fix", &excluded, &Redactor::new()),
        Some(Err("its SKILL.md is excluded as a secret".to_owned()))
    );
    scratch.file(
        "project/.openclank/skills/fix/SKILL.md",
        &skill("renamed", "x", ""),
    );
    assert_eq!(
        skills.invoked("/fix", &Exclusions::default(), &Redactor::new()),
        Some(Err("its SKILL.md no longer names it fix".to_owned()))
    );
}

#[test]
fn frontmatter_values_are_read_as_yaml_strings() {
    let (_scratch, skills, problems) = found(&[
        (
            "user/deploy/SKILL.md",
            "---\nname: deploy # deployment helper\ndescription: |+\n  Ships it.\n  Carefully.\n---\n",
        ),
        (
            "user/lint/SKILL.md",
            "---\nname: 'lint'\ndescription: >-\n  Runs the\n  linters.\n---\n",
        ),
        (
            "user/plain/SKILL.md",
            "---\nname: plain\ndescription:\n  Deploy the service.\n  Use for releases.\n---\n",
        ),
        (
            "user/escaped/SKILL.md",
            "---\nname: \"\\u0065scaped\"\ndescription: \"Spans\n  two lines.\"\n---\n",
        ),
        (
            "user/quote/SKILL.md",
            "---\nname: \"quote\" # named\ndescription: \"Says \\\"hi\\\" # not a comment\"\n---\n",
        ),
    ]);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        skills.get("deploy").unwrap().description,
        "Ships it.\nCarefully.\n"
    );
    assert_eq!(skills.get("lint").unwrap().description, "Runs the linters.");
    assert_eq!(
        skills.get("plain").unwrap().description,
        "Deploy the service. Use for releases."
    );
    assert_eq!(
        skills.get("escaped").unwrap().description,
        "Spans two lines."
    );
    assert_eq!(
        skills.get("quote").unwrap().description,
        "Says \"hi\" # not a comment"
    );
}

#[test]
fn a_built_in_skill_sends_its_text_and_one_of_yours_replaces_it_with_a_note() {
    let (scratch, skills, notes) = found(&[(
        "project/.openclank/skills/fix/SKILL.md",
        &skill("fix", "x", "Fix it our way.\n"),
    )]);
    let none = Exclusions::default();
    let commit = skills
        .invoked("/commit  only the parser\n", &none, &Redactor::new())
        .unwrap()
        .unwrap();
    assert_eq!(commit.path, None);
    assert!(
        commit
            .text
            .starts_with("The user invoked the built-in skill commit:\n\nCommit the changes"),
        "{}",
        commit.text
    );
    assert!(
        commit
            .text
            .ends_with("Don't push.\n\nARGUMENTS: only the parser"),
        "{}",
        commit.text
    );
    for name in ["create", "pr", "review", "test"] {
        let invoked = invoke(&skills, &format!("/{name}"));
        assert!(
            invoked.starts_with(&format!("The user invoked the built-in skill {name}:")),
            "{invoked}"
        );
    }
    let review = invoke(&skills, "/review the parser");
    assert!(
        review.contains("Call `delegate` with the agent `reviewer`")
            && review.contains("Don't change any file.")
            && review.ends_with("ARGUMENTS: the parser"),
        "{review}"
    );
    assert!(invoke(&skills, "/fix").ends_with("Fix it our way."));
    let fix = scratch.join("project/.openclank/skills/fix/SKILL.md");
    assert_eq!(
        notes,
        [format!("{} replaces the built-in skill fix", fix.display())]
    );
    assert_eq!(
        skills.listing().matches("\n- ").count(),
        1,
        "{}",
        skills.listing()
    );
}

#[test]
fn the_built_in_skills_say_what_they_say() {
    let all = BUILT_IN
        .iter()
        .fold(String::new(), |mut all, (name, body)| {
            writeln!(all, "# {name}\n{body}").unwrap();
            all
        });
    insta::assert_snapshot!(all);
}

/// The frontmatter of each example `/create` shows, as a file of its own.
fn create_examples() -> Vec<String> {
    let (_, body) = BUILT_IN.iter().find(|(name, _)| *name == "create").unwrap();
    body.split("\n---\n")
        .skip(1)
        .step_by(2)
        .map(|fields| format!("---\n{fields}\n---\n"))
        .collect()
}

#[test]
fn create_sends_the_kind_and_the_request_after_its_text() {
    let (_scratch, skills, _) = found(&[]);
    for request in ["skill drafts release notes", "agent checks migrations"] {
        let invoked = invoke(&skills, &format!("/create {request}"));
        assert!(
            invoked.starts_with("The user invoked the built-in skill create:")
                && invoked.ends_with(&format!("\n\nARGUMENTS: {request}")),
            "{invoked}"
        );
    }
}

#[test]
fn creates_examples_are_a_skill_and_an_agent_and_it_names_every_tool_an_agent_can_have() {
    let [skill, agent] = <[String; 2]>::try_from(create_examples()).unwrap();
    let (scratch, skills, problems) = found(&[
        (
            "project/.openclank/skills/write-release-notes/SKILL.md",
            &skill,
        ),
        ("project/.openclank/agents/example.md", &agent),
    ]);
    assert_eq!(problems, Vec::<String>::new());
    assert!(skills.get("write-release-notes").is_some());
    let folders = Folders {
        skills: None,
        agents: None,
        home: None,
        project: scratch.join("project"),
        reserved: &[],
    };
    let (agents, problems) = Agents::discover(&folders, &Exclusions::default(), &Redactor::new());
    assert_eq!(problems, Vec::<String>::new());
    assert!(agents.get("migration-checker").unwrap().path.is_some());
    let (last, rest) = TOOLS.split_last().unwrap();
    let listed = format!(
        "{} and {last}, or `mcp__<server>__<tool>` and `mcp__<server>`",
        rest.join(", ")
    );
    assert!(
        BUILT_IN
            .iter()
            .any(|(name, text)| *name == "create" && text.contains(&listed)),
        "{listed}"
    );
}
