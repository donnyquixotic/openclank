use super::*;
use crate::scratch::Scratch;

fn skill(name: &str, description: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
}

/// A user and a project skills directory under one scratch directory.
fn found(files: &[(&str, &str)]) -> (Scratch, Skills, Vec<String>) {
    let scratch = Scratch::new();
    for (path, text) in files {
        scratch.file(path, text);
    }
    let (skills, problems) = Skills::discover(
        Some(&scratch.join("user")),
        &scratch.join("project"),
        &["model", "resume"],
    );
    (scratch, skills, problems)
}

#[test]
fn skills_come_from_both_directories_and_yours_wins_a_shared_name() {
    let (scratch, skills, problems) = found(&[
        (
            "user/deploy/SKILL.md",
            &skill("deploy", "Yours.", "user body"),
        ),
        (
            "project/deploy/SKILL.md",
            &skill("deploy", "The project's.", ""),
        ),
        (
            "project/lint/SKILL.md",
            &skill("lint", "Runs the linters.", ""),
        ),
    ]);
    assert_eq!(problems, Vec::<String>::new());
    let deploy = skills.get("deploy").unwrap();
    assert_eq!(deploy.description, "Yours.");
    assert_eq!(deploy.body, "user body");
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
fn the_name_defaults_to_the_directory_and_block_descriptions_are_read() {
    let (_scratch, skills, problems) = found(&[(
        "project/release-notes/SKILL.md",
        "---\ndescription: >\n  Drafts release notes\n  from the log.\nallowed-tools: Bash\n---\nbody",
    )]);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        skills.get("release-notes").unwrap().description,
        "Drafts release notes from the log."
    );
}

#[test]
fn a_skill_that_cannot_be_offered_is_left_out_with_the_reason() {
    let (_scratch, skills, problems) = found(&[
        ("project/plain/SKILL.md", "no frontmatter"),
        ("project/quiet/SKILL.md", "---\nname: quiet\n---\n"),
        ("project/bad/SKILL.md", &skill("Bad Name", "x", "")),
        ("project/model/SKILL.md", &skill("model", "x", "")),
        ("project/ok/SKILL.md", &skill("ok", "\"Quoted.\"", "")),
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
            "SKILL.md starts with no frontmatter",
            "it has no description",
        ]
    );
}

#[test]
fn invoking_a_skill_sends_its_text_with_the_arguments() {
    let (_scratch, skills, _) = found(&[
        (
            "project/fix/SKILL.md",
            &skill("fix", "x", "Fix $ARGUMENTS now.\n"),
        ),
        ("project/plan/SKILL.md", &skill("plan", "x", "Plan it.\n")),
    ]);
    let path = |name: &str| skills.get(name).unwrap().path.display().to_string();
    let (_, text) = skills.invoked("/fix the parser").unwrap();
    assert_eq!(
        text,
        format!(
            "The user invoked the skill fix ({}):\n\nFix the parser now.",
            path("fix")
        )
    );
    let (_, text) = skills.invoked("/plan the parser").unwrap();
    assert_eq!(
        text,
        format!(
            "The user invoked the skill plan ({}):\n\nPlan it.\n\nARGUMENTS: the parser",
            path("plan")
        )
    );
    assert_eq!(
        skills.invoked("/plan").unwrap().1.lines().last(),
        Some("Plan it.")
    );
    assert!(skills.invoked("/other").is_none());
    assert!(skills.invoked("plan").is_none());
}

#[test]
fn no_skills_directory_means_no_skills() {
    let (_scratch, skills, problems) = found(&[]);
    assert_eq!(skills.listing(), "");
    assert_eq!(problems, Vec::<String>::new());
}
