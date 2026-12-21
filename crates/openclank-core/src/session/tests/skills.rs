//! Skills in a session: the prompt lists them, `/name` sends one's text,
//! and the model reads one without asking.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::record::{SkillLoaded, ToolStatus};
use crate::skills::Folders;

use crate::tools::FileTools;
use crate::workspace::Workspace;

#[test]
fn a_skill_is_listed_invoked_with_its_arguments_and_read_without_asking() {
    let root = Scratch::new();
    root.file("work/src/lib.rs", "");
    root.file(
        "user/deploy/SKILL.md",
        "---\nname: deploy\ndescription: Ships it.\n---\nShip $ARGUMENTS carefully.\n",
    );
    let (skills, _) = Skills::discover(
        &Folders {
            skills: Some(root.join("user")),
            agents: None,
            home: None,
            project: root.join("work"),
            reserved: &[],
        },
        &crate::permissions::Exclusions::default(),
        &Redactor::new(),
    );
    let path = skills.get("deploy").unwrap().path.display().to_string();
    let read = json!({ "path": path }).to_string();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("a", "read", &read)]),
        reply("done"),
    ]));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root.join("work"), &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup.skills = skills;
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            match appended.record.body {
                RecordBody::ApprovalRequested(_) => panic!("an unexpected prompt"),
                RecordBody::TurnFinished(_) => sender.try_send(Command::Quit).unwrap(),
                _ => {}
            }
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    let input = session
        .submit("/deploy staging".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();

    let invoked = format!("The user invoked the skill deploy ({path}):\n\nShip staging carefully.");
    let bodies = files::bodies_of(&store);
    assert!(bodies.contains(&RecordBody::SkillLoaded(SkillLoaded {
        input,
        name: "deploy".to_owned(),
        path: Some(path.clone()),
        text: invoked.clone(),
    })));
    let request = &provider.requests()[0];
    assert!(request.system.iter().any(|block| {
        block
            .text
            .contains(&format!("- deploy: Ships it. ({path})"))
    }));
    assert_eq!(
        request.messages[0].content,
        [
            ContentBlock::Text {
                text: "/deploy staging".to_owned()
            },
            ContentBlock::Text { text: invoked },
        ]
    );
    let read = bodies.iter().find_map(|body| match body {
        RecordBody::ToolOutcome(outcome) => Some(outcome.status),
        _ => None,
    });
    assert_eq!(read, Some(ToolStatus::Ok));
}

#[test]
fn a_skill_excluded_while_the_session_is_idle_is_not_sent() {
    let root = Scratch::new();
    root.file(
        "work/.openclank/skills/deploy/SKILL.md",
        "---\nname: deploy\ndescription: Ships it.\n---\nSECRET STEPS\n",
    );
    let workspace = Workspace::open(&root.join("work"), &[]).unwrap();
    let rule_files = RuleFiles::new(&workspace, Some(&root.join("config")), &root.join("data"));
    let (skills, _) = Skills::discover(
        &Folders {
            skills: None,
            agents: None,
            home: None,
            project: root.join("work"),
            reserved: &[],
        },
        &crate::permissions::Exclusions::default(),
        &Redactor::new(),
    );
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.rules = rule_files.load();
    setup.rule_files = Some(rule_files);
    setup.skills = skills;
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind
            && matches!(appended.record.body, RecordBody::TurnFinished(_))
        {
            sender.try_send(Command::Quit).unwrap();
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    root.file(
        "work/.openclank/config.toml",
        "exclude = [\".openclank/skills/deploy/\"]\n",
    );
    session
        .submit("/deploy".to_owned(), InputSource::Tui)
        .unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::SkillLoaded(_)))
    );
    let request = &provider.requests()[0];
    assert_eq!(
        request.messages[0].content,
        [ContentBlock::Text {
            text: "/deploy".to_owned()
        }]
    );
}
