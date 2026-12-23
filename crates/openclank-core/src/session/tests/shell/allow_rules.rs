//! `/permissions add` and `remove`: your allow rules added and taken out
//! from a line you submit, and nothing else changing them.

use super::*;
use crate::permissions::Autonomy;

/// What a turn showed and refused when `before` reached the session first,
/// with the model making each shell call of `commands`, none answered.
fn after(project: &Project, before: &[Command], commands: &[&str]) -> Ran {
    turn_with(
        project,
        PermissionMode::Ask,
        Ending::Interactive,
        commands,
        Vec::new(),
        before,
        &|| {},
        Backend::default(),
    )
}

/// The messages of the refusals about rules.
fn refused(ran: &Ran) -> Vec<&str> {
    ran.bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) if error.class == "rules" => Some(error.message.as_str()),
            _ => None,
        })
        .collect()
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_default()
}

#[test]
fn add_saves_your_rule_in_the_projects_file_and_it_decides_at_once() {
    let project = Project::new("");
    let ran = after(
        &project,
        &[Command::AddAllowRule("cargo build".to_owned())],
        &["cargo build --release"],
    );
    assert_eq!(project.saved(), "allow = [\"cargo build\"]\n");
    assert_eq!(ran.commands, ["cargo build --release"]);
    assert_eq!(ran.prompts(), Vec::<Vec<String>>::new());
    let shown = ran.permissions()[0];
    let listed = shown
        .rules
        .iter()
        .find(|rule| rule.rule == "cargo build")
        .unwrap();
    assert_eq!(
        (listed.decision, listed.source.as_deref()),
        (
            Decision::Allow,
            Some(project.files.project().display().to_string().as_str())
        )
    );
}

#[test]
fn add_refuses_what_isnt_a_rule_with_the_parsers_words_and_changes_nothing() {
    let project = Project::new("");
    let yours = "# mine\nallow = [\"npm test\"]\n";
    fs::create_dir_all(project.files.project().parent().unwrap()).unwrap();
    fs::write(project.files.project(), yours).unwrap();
    let ran = after(&project, &[Command::AddAllowRule("a && b".to_owned())], &[]);
    assert_eq!(
        refused(&ran),
        ["Not a rule: a rule is a command prefix: plain words, no operators or assignments"]
    );
    assert_eq!(project.saved(), yours);
    assert_eq!(ran.permissions().len(), 0);
}

#[test]
fn remove_takes_a_switch_rule_out_of_your_global_file_and_the_switch_reads_off() {
    let project = Project::new("");
    project.files.switch(Autonomy::Git, true).unwrap();
    let ran = after(
        &project,
        &[Command::RemoveAllowRule("git add".to_owned())],
        &[],
    );
    assert_eq!(refused(&ran), Vec::<&str>::new());
    let global = fs::read_to_string(project.files.global().unwrap()).unwrap();
    assert!(!global.contains("\"git add\""), "{global}");
    assert!(global.contains("\"git commit\""), "{global}");
    let shown = ran.permissions()[0];
    assert!(
        shown.switches.contains(&(Autonomy::Git, false)),
        "{:?}",
        shown.switches
    );
}

#[test]
fn remove_leaves_deny_and_ask_rules_and_the_repository_configuration_and_says_so() {
    let project = Project::new("deny = [\"make clean\"]\nask = [\"git add\"]\n");
    let config = project.scratch.join("repo/.openclank/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "deny = [\"git add\"]\n").unwrap();
    let global = read(project.files.global().unwrap());
    let ran = after(
        &project,
        &[
            Command::RemoveAllowRule("make clean".to_owned()),
            Command::RemoveAllowRule("git add".to_owned()),
        ],
        &[],
    );
    assert_eq!(
        refused(&ran),
        [
            "No allow rule of yours reads `make clean`.",
            "No allow rule of yours reads `git add`.",
        ]
    );
    assert_eq!(read(project.files.global().unwrap()), global);
    assert_eq!(read(&config), b"deny = [\"git add\"]\n");
    assert_eq!(ran.permissions().len(), 0);
}

#[test]
fn text_naming_permissions_add_is_input_for_the_model_and_changes_no_rule() {
    let project = Project::new("");
    let line = "/permissions add rm";
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![reply(line)]));
    let mut setup = setup(provider, &PLAIN);
    setup.rules = project.files.load();
    setup.rule_files = Some(project.files.clone());
    let (sender, receiver) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind
            && matches!(appended.record.body, RecordBody::TurnFinished(_))
        {
            sender.try_send(Command::Quit).unwrap();
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit(line.to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(receiver, Ending::Interactive, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    assert!(
        bodies
            .iter()
            .any(|body| matches!(body, RecordBody::UserInput(input) if input.text == line))
    );
    assert_eq!(project.saved(), "");
    assert!(
        !project
            .files
            .load()
            .rules()
            .iter()
            .any(|rule| rule.to_string() == "rm")
    );
}

#[test]
fn add_refuses_a_wildcard_or_quotes_and_changes_nothing() {
    let project = Project::new("");
    let ran = after(
        &project,
        &[
            Command::AddAllowRule("cargo *".to_owned()),
            Command::AddAllowRule("'cargo build'".to_owned()),
        ],
        &[],
    );
    let why = "Not a rule: a rule is a command prefix and needs no wildcard or quotes; `cargo` covers `cargo build`.";
    assert_eq!(refused(&ran), [why, why]);
    assert_eq!(project.saved(), "");
}

#[test]
fn a_remove_that_fails_on_the_second_file_says_what_it_took_out() {
    let project = Project::new("allow = [\"git add\"]\n");
    fs::create_dir_all(project.files.project().parent().unwrap()).unwrap();
    fs::write(project.files.project(), "allow = [").unwrap();
    let ran = after(
        &project,
        &[
            Command::RemoveAllowRule("git add".to_owned()),
            Command::ShowPermissions,
        ],
        &[],
    );
    let [said] = refused(&ran)[..] else {
        panic!("{:?}", refused(&ran));
    };
    let global = project.files.global().unwrap();
    assert!(
        said.starts_with(&format!(
            "Took `git add` out of {}, but not out of {}: ",
            global.display(),
            project.files.project().display()
        )),
        "{said}"
    );
    assert!(!fs::read_to_string(global).unwrap().contains("git add"));
    // The rules in force are read again, so the panel no longer lists it.
    let shown = ran.permissions()[0];
    assert!(
        !shown.rules.iter().any(|rule| rule.rule == "git add"),
        "{:?}",
        shown.rules
    );
}

/// Submits `/permissions add` for each of `adds` with `global` and `saved` as
/// your two files, checks both stay as they were and no rules are shown, and
/// gives what was refused.
fn refused_adds(global: &str, saved: &str, adds: &[&str], shell: Shell) -> (Project, Vec<String>) {
    let project = Project::new(global);
    fs::create_dir_all(project.files.project().parent().unwrap()).unwrap();
    fs::write(project.files.project(), saved).unwrap();
    let before: Vec<Command> = adds
        .iter()
        .map(|rule| Command::AddAllowRule((*rule).to_owned()))
        .collect();
    let backend = Backend {
        shell,
        ..Backend::default()
    };
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &[],
        Vec::new(),
        &before,
        &|| {},
        backend,
    );
    assert_eq!(read(project.files.global().unwrap()), global.as_bytes());
    assert_eq!(project.saved(), saved);
    assert_eq!(ran.permissions().len(), 0);
    let said = refused(&ran).into_iter().map(str::to_owned).collect();
    (project, said)
}

#[test]
fn add_refuses_a_rule_you_have_naming_its_file_and_the_projects_when_both_hold_it() {
    let (project, said) = refused_adds(
        "allow = [\"npm test\", \"cargo build\"]\n",
        "# mine\nallow = [\"cargo   build\"]\n",
        &["cargo  build", "npm test"],
        Shell::Bash,
    );
    assert_eq!(
        said,
        [
            format!(
                "Not added: `cargo build` is already an allow rule of yours, in {}.",
                project.files.project().display()
            ),
            format!(
                "Not added: `npm test` is already an allow rule of yours, in {}.",
                project.files.global().unwrap().display()
            ),
        ]
    );
}

#[test]
fn add_refuses_a_rule_a_deny_always_refuses_and_says_which() {
    let (project, said) = refused_adds(
        "deny = [\"rm\"]\n",
        "",
        &["rm -rf /", "rm notes.txt"],
        Shell::Bash,
    );
    assert_eq!(
        said,
        [
            "Not added: the built-in deny list refuses removing / or ~ recursively, and no rule lifts it.".to_owned(),
            format!(
                "Not added: the deny rule `rm` in {} refuses it. Take that rule out of the file first.",
                project.files.global().unwrap().display()
            ),
        ]
    );
    let (_, said) = refused_adds("", "", &["Format-Volume"], Shell::PowerShell);
    assert_eq!(
        said,
        [
            "Not added: the built-in deny list refuses formatting or clearing a disk, and no rule lifts it."
        ]
    );
}

#[test]
fn add_refuses_an_mcp_tool_whose_name_or_server_a_deny_rule_names_and_says_which() {
    let (project, said) = refused_adds(
        "allow = [\"mcp__linear\"]\ndeny = [\"mcp__github\", \"mcp__linear__delete\"]\n",
        "",
        &["mcp__github__list", "mcp__github", "mcp__linear__delete"],
        Shell::Bash,
    );
    let denied = |rule| {
        format!(
            "Not added: the deny rule `{rule}` in {} refuses it. Take that rule out of the file first.",
            project.files.global().unwrap().display()
        )
    };
    assert_eq!(
        said,
        [
            denied("mcp__github"),
            denied("mcp__github"),
            denied("mcp__linear__delete"),
        ]
    );
}

#[test]
fn add_refuses_a_tool_of_an_mcp_server_you_allow_and_names_that_rule() {
    let (project, said) = refused_adds(
        "allow = [\"mcp__github\"]\n",
        "",
        &["mcp__github__list"],
        Shell::Bash,
    );
    assert_eq!(
        said,
        [format!(
            "Not added: `mcp__github` is already an allow rule of yours, in {}.",
            project.files.global().unwrap().display()
        )]
    );
}

#[test]
fn add_saves_an_mcp_tool_or_server_no_rule_of_yours_settles() {
    let project = Project::new(
        "allow = [\"mcp__github__list\"]\ndeny = [\"mcp__linear\", \"mcp__github__delete\"]\n",
    );
    let adds = ["mcp__github__search", "mcp__linear2__list", "mcp__github"]
        .map(|rule| Command::AddAllowRule(rule.to_owned()));
    let ran = after(&project, &adds, &[]);
    assert_eq!(refused(&ran), Vec::<&str>::new());
    assert_eq!(
        project.saved(),
        "allow = [\"mcp__github__search\", \"mcp__linear2__list\", \"mcp__github\"]\n"
    );
}

#[test]
fn add_saves_a_rule_only_a_broader_allow_or_a_narrower_deny_rule_of_yours_covers() {
    let project = Project::new("allow = [\"cargo\"]\nask = [\"make\"]\ndeny = [\"npm publish\"]\n");
    let adds = ["cargo build", "make", "npm", "rm", "dd"]
        .map(|rule| Command::AddAllowRule(rule.to_owned()));
    let ran = after(&project, &adds, &[]);
    assert_eq!(refused(&ran), Vec::<&str>::new());
    assert_eq!(
        project.saved(),
        "allow = [\"cargo build\", \"make\", \"npm\", \"rm\", \"dd\"]\n"
    );
}

#[test]
fn add_reads_the_files_as_they_are_now() {
    let project = Project::new("deny = [\"npm\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &[],
        Vec::new(),
        &[Command::AddAllowRule("npm test".to_owned())],
        &|| fs::write(project.files.global().unwrap(), "").unwrap(),
        Backend::default(),
    );
    assert_eq!(refused(&ran), Vec::<&str>::new());
    assert_eq!(project.saved(), "allow = [\"npm test\"]\n");
}
