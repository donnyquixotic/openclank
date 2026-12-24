//! Skills and agents found again at each turn's start: one written during
//! the session is offered from the next turn, the transcript notes what
//! changed once, and an agent at work keeps what it started with.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};

use super::delegate::{BOUNDARIES, Delegation, agent, agents_on_their_own, delegating};
use super::*;
use crate::permissions::Exclusions;
use crate::record::SkillLoaded;
use crate::tools::FileTools;
use crate::workspace::Workspace;

const NOTES: &str = "---\nname: notes\ndescription: Takes notes.\n---\nNote $ARGUMENTS.\n";

/// Where `d`'s session finds its skills and agents: your skills in
/// `skills/`, your agents in `user/`, and the project's in `repo/`; no
/// skill may be named `help`.
fn folders(d: &Delegation) -> Folders {
    Folders {
        skills: Some(d.root.join("skills")),
        agents: Some(d.root.join("user")),
        home: None,
        project: d.root.join("repo"),
        reserved: &["help"],
    }
}

/// A session over `responses` that finds its skills and agents again at
/// each turn's start.
fn finding(responses: Vec<Vec<Scripted>>, models: FakeModels, roles: Roles) -> Delegation {
    let mut d = Delegation::with(&[], responses, PermissionMode::Allow, None, models, roles);
    d.session.folders = Some(folders(&d));
    d
}

/// The notes the session's turns gave, in order.
pub(super) fn notes(d: &Delegation) -> Vec<String> {
    let events = d.events.lock().unwrap();
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Found(notes) => Some(notes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The system prompt `provider`'s request `at` sent.
fn system(provider: &FakeProvider, at: usize) -> String {
    provider.requests()[at]
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

#[test]
fn a_skill_the_model_writes_is_listed_and_invoked_from_the_next_turn() {
    let write = json!({ "path": ".openclank/skills/notes/SKILL.md", "content": NOTES }).to_string();
    let mut d = finding(
        vec![
            calls(&[("w", "write", &write)]),
            reply("Written."),
            reply("Noted."),
        ],
        FakeModels::default(),
        Roles::default(),
    );
    d.say("Write a notes skill.");
    assert!(!system(&d.provider, 1).contains("- notes:"));
    d.say("/notes the plan");
    assert!(system(&d.provider, 2).contains("- notes: Takes notes."));
    let loaded = files::bodies_of(&d.store)
        .into_iter()
        .find_map(|body| match body {
            RecordBody::SkillLoaded(SkillLoaded { name, text, .. }) => Some((name, text)),
            _ => None,
        })
        .unwrap();
    assert_eq!(loaded.0, "notes");
    assert!(loaded.1.ends_with("Note the plan."), "{}", loaded.1);
    assert_eq!(notes(&d), ["skill notes added"]);
}

#[test]
fn an_agent_added_between_turns_is_offered_noted_with_its_model_and_runs() {
    let (models, roles, agent_model) = agents_on_their_own(vec![reply("Scribed.")]);
    let mut d = finding(
        vec![
            reply("Hello."),
            delegating("scribe", "Write it down."),
            reply("Started."),
        ],
        models,
        roles,
    );
    d.say("Hello.");
    d.root.file(
        "user/scribe.md",
        &agent(
            "name: scribe\ndescription: Writes things down.\nmodel: fake/agents",
            "Scribe.",
        ),
    );
    d.say("Have the scribe write it down.");
    d.finish_agents();
    let delegate = |at: usize| {
        let requests = d.provider.requests();
        let tool = requests[at]
            .tools
            .iter()
            .find(|tool| tool.name == "delegate");
        tool.unwrap().description.clone()
    };
    assert!(!delegate(0).contains("- scribe:"));
    assert!(delegate(1).contains("- scribe: Writes things down."));
    assert_eq!(
        agent_model.requests()[0].system[0].text,
        format!("Scribe.{BOUNDARIES}")
    );
    assert_eq!(notes(&d), ["agent scribe added (model: fake/agents)"]);
}

#[test]
fn unchanged_folders_keep_the_prompt_and_tools_byte_for_byte_and_note_nothing() {
    let mut d = finding(
        vec![reply("One."), reply("Two."), reply("Three.")],
        FakeModels::default(),
        Roles::default(),
    );
    d.root.file("skills/notes/SKILL.md", NOTES);
    d.say("One.");
    d.events.lock().unwrap().clear();
    d.say("Two.");
    d.say("Three.");
    let requests = d.provider.requests();
    assert!(system(&d.provider, 1).contains("- notes: Takes notes."));
    assert_eq!(requests[1].system, requests[2].system);
    assert_eq!(requests[1].tools, requests[2].tools);
    assert_eq!(notes(&d), Vec::<String>::new());
}

#[test]
fn a_skill_dropped_or_changed_is_noted_and_leaves_or_changes_the_list() {
    let mut d = finding(
        vec![reply("One."), reply("Two."), reply("Three.")],
        FakeModels::default(),
        Roles::default(),
    );
    d.root.file("skills/notes/SKILL.md", NOTES);
    d.say("One.");
    d.root.file(
        "skills/notes/SKILL.md",
        &NOTES.replace("Takes notes.", "Keeps notes."),
    );
    d.say("Two.");
    fs::remove_dir_all(d.root.join("skills/notes")).unwrap();
    d.say("Three.");
    assert!(system(&d.provider, 1).contains("- notes: Keeps notes."));
    assert!(!system(&d.provider, 2).contains("- notes:"));
    assert_eq!(
        notes(&d),
        [
            "skill notes added",
            "skill notes changed",
            "skill notes dropped"
        ]
    );
}

#[test]
fn a_bad_file_written_during_the_session_is_noted_once() {
    let mut d = finding(
        vec![reply("One."), reply("Two."), reply("Three.")],
        FakeModels::default(),
        Roles::default(),
    );
    d.say("One.");
    d.root.file(
        "skills/broken/SKILL.md",
        "---\nname: broken\n---\nNo description.\n",
    );
    d.say("Two.");
    d.say("Three.");
    let broken = d.root.join("skills/broken");
    assert_eq!(
        notes(&d),
        [format!(
            "the skill in {} is left out: it has no description",
            broken.display()
        )]
    );
}

#[test]
fn a_skill_that_replaces_a_built_in_one_is_noted_once() {
    let mut d = finding(
        vec![reply("One."), reply("Two."), reply("Three.")],
        FakeModels::default(),
        Roles::default(),
    );
    d.say("One.");
    d.root.file(
        "skills/create/SKILL.md",
        "---\nname: create\ndescription: Creates.\n---\nCreate.\n",
    );
    d.say("Two.");
    d.say("Three.");
    let create = d.root.join("skills/create/SKILL.md");
    assert_eq!(
        notes(&d),
        [
            "skill create added".to_owned(),
            format!("{} replaces the built-in skill create", create.display()),
        ]
    );
}

#[test]
fn a_skill_named_like_a_command_is_left_out_as_at_start() {
    let mut d = finding(
        vec![reply("One."), reply("Two.")],
        FakeModels::default(),
        Roles::default(),
    );
    d.say("One.");
    d.root.file(
        "skills/help/SKILL.md",
        "---\nname: help\ndescription: Helps.\n---\nHelp.\n",
    );
    d.say("Two.");
    let help = d.root.join("skills/help");
    assert_eq!(
        notes(&d),
        [format!(
            "the skill in {} is left out: /help is a command of its own",
            help.display()
        )]
    );
    assert!(!system(&d.provider, 1).contains("- help:"));
}

#[test]
fn an_agent_at_work_keeps_the_skills_and_definition_it_started_with() {
    let gate = Arc::new(AtomicBool::new(false));
    let mut first = vec![Scripted::Gate(Arc::clone(&gate))];
    first.extend(calls(&[("g", "glob", r#"{"pattern":"*"}"#)]));
    let (models, roles, agent_model) = agents_on_their_own(vec![first, reply("Worked.")]);
    let mut d = finding(
        vec![delegating("worker", "Work."), reply("Started.")],
        models,
        roles,
    );
    d.say("Start the worker.");
    d.root.file("skills/notes/SKILL.md", NOTES);
    d.root.file(
        "user/worker.md",
        &agent("name: worker\ndescription: Works.", "Changed."),
    );
    gate.store(true, Ordering::SeqCst);
    d.finish_agents();
    let requests = agent_model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].system[0].text, format!("Work.{BOUNDARIES}"));
    assert!(!system(&agent_model, 1).contains("- notes:"));
}

#[test]
fn a_session_given_a_skill_midway_resumes_and_invokes_it() {
    let mut d = finding(vec![reply("One.")], FakeModels::default(), Roles::default());
    d.say("One.");
    d.root.file("skills/notes/SKILL.md", NOTES);
    let folders = folders(&d);
    let Delegation {
        root,
        store,
        session,
        ..
    } = d;
    let id = session.id();
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(vec![reply("Noted.")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root.join("repo"), &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    setup.folders = Some(folders);
    let mut resumed = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    resumed
        .submit("/notes the plan".to_owned(), InputSource::Tui)
        .unwrap();
    let finished = block_on(resumed.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert!(system(&provider, 0).contains("- notes: Takes notes."));
    assert!(
        files::bodies_of(&store)
            .iter()
            .any(|body| matches!(body, RecordBody::SkillLoaded(loaded) if loaded.name == "notes"))
    );
}
