//! `/undo`: the newest turn's file changes are put back from the
//! records and the kept copies, with one confirmation when a file changed
//! after the turn ended.

use std::fs;

use super::*;
use crate::frontend::Command;
use crate::record::{TurnFiles, Undone};
use crate::scratch::Scratch;
use crate::session::inbox::Inbound;
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// A session in auto-edit mode over a scratch project, its model answering
/// with `responses` in order.
struct Project {
    root: Scratch,
    store: Store,
    provider: Arc<FakeProvider>,
    events: Arc<Mutex<Vec<Event>>>,
    session: Session,
}

impl Project {
    fn new(files: &[(&str, &str)], responses: Vec<Vec<Scripted>>) -> Self {
        Self::with_shell(files, responses, None)
    }

    fn with_shell(
        files: &[(&str, &str)],
        responses: Vec<Vec<Scripted>>,
        shell: Option<shell::Backend>,
    ) -> Self {
        let root = Scratch::new();
        for (path, text) in files {
            root.file(path, text);
        }
        let store = Store::new();
        let provider = Arc::new(FakeProvider::new(responses));
        let mut setup = setup(Arc::clone(&provider), &PLAIN);
        setup.mode = PermissionMode::AutoEdit;
        setup.files = Some(Arc::new(FileTools::new(
            Workspace::open(&root, &[]).unwrap(),
            None,
            &crate::permissions::Exclusions::default(),
            Arc::default(),
        )));
        setup.shell = shell.map(|backend| Arc::new(backend) as Arc<_>);
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let session = Session::start(
            writer(&store),
            setup,
            Box::new(move |event| sink.lock().unwrap().push(event)),
        )
        .unwrap();
        Self {
            root,
            store,
            provider,
            events,
            session,
        }
    }

    fn say(&mut self, text: &str) {
        self.session
            .submit(text.to_owned(), InputSource::Tui)
            .unwrap();
        block_on(self.session.run_turn(&CancellationToken::new())).unwrap();
    }

    /// Asks for an undo, or with `confirmed`, answers yes about that turn.
    fn undo(&mut self, confirmed: Option<u32>) {
        self.session
            .handle(Inbound::Command(Command::Undo { confirmed }), None)
            .unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.root.join(path)).ok()
    }

    fn undone(&self) -> Vec<Undone> {
        files::bodies_of(&self.store)
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::Undone(undone) => Some(undone),
                _ => None,
            })
            .collect()
    }

    fn errors(&self) -> Vec<String> {
        files::bodies_of(&self.store)
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::Error(error) => Some(error.message),
                _ => None,
            })
            .collect()
    }

    /// The confirmations `/undo` asked, taking them.
    fn asked(&self) -> Vec<String> {
        let mut events = self.events.lock().unwrap();
        let asked = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::UndoAsks { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        events.clear();
        asked
    }
}

fn read(path: &str) -> Vec<Scripted> {
    calls(&[("r", "read", &format!(r#"{{"path":"{path}"}}"#))])
}

fn edit(path: &str, old: &str, new: &str) -> Vec<Scripted> {
    calls(&[(
        "e",
        "edit",
        &format!(r#"{{"path":"{path}","old_string":"{old}","new_string":"{new}"}}"#),
    )])
}

fn write(path: &str, content: &str) -> Vec<Scripted> {
    calls(&[(
        "w",
        "write",
        &format!(r#"{{"path":"{path}","content":"{content}"}}"#),
    )])
}

/// A project where turn 1 edited `kept.txt` from "one" to "two" and
/// created `new.txt`.
fn edited() -> Project {
    let mut project = Project::new(
        &[("kept.txt", "one\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            write("new.txt", "fresh"),
            reply("Done."),
            reply("Next."),
        ],
    );
    project.say("change the files");
    project
}

#[test]
fn an_edited_file_is_restored_and_a_created_one_deleted() {
    let mut project = edited();
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
    project.undo(None);
    assert_eq!(project.asked(), Vec::<String>::new());
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
    assert_eq!(project.read("new.txt"), None);
    let [undone] = project.undone().try_into().unwrap();
    assert_eq!(
        undone,
        Undone {
            turn: 1,
            input: "change the files".to_owned(),
            restored: vec!["kept.txt".to_owned()],
            deleted: vec!["new.txt".to_owned()],
            skipped: Vec::new(),
            failed: Vec::new(),
            commands: 0,
            agents: Vec::new(),
        }
    );
    project.undo(None);
    assert_eq!(project.errors(), ["Nothing to undo."]);
}

#[test]
fn the_next_request_tells_the_model_what_was_undone() {
    let mut project = edited();
    project.undo(None);
    project.say("now what");
    let request = project.provider.requests().pop().unwrap();
    let texts: Vec<String> = request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts[texts.len() - 2..],
        [
            "now what".to_owned(),
            "The user ran /undo, which put back the files turn 1 changed to what they held before it. Restored: kept.txt. Deleted: new.txt. These files may differ from what you last read.".to_owned()
        ]
    );
}

#[test]
fn undoing_again_goes_back_a_turn_and_skips_one_without_file_changes() {
    let mut project = Project::new(
        &[("kept.txt", "one\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            reply("Done."),
            edit("kept.txt", "two", "three"),
            reply("Done."),
            reply("Nothing to change."),
        ],
    );
    project.say("first");
    project.say("second");
    project.say("third");
    project.undo(None);
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
    project.undo(None);
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
    let turns: Vec<u32> = project.undone().iter().map(|undone| undone.turn).collect();
    assert_eq!(turns, [2, 1]);
    project.undo(None);
    assert_eq!(project.errors(), ["Nothing to undo."]);
}

#[test]
fn a_file_changed_after_the_turn_asks_first_and_no_leaves_everything() {
    let mut project = edited();
    project.root.file("kept.txt", "mine\n");
    project.root.file("new.txt", "also mine");
    project.undo(None);
    let [asked] = project.asked().try_into().unwrap();
    assert_eq!(
        asked,
        "Undo turn 1 (\"change the files\")? These files changed after it; those changes will be lost:\n  kept.txt   changed\n  new.txt   created by the turn, then changed; will be deleted"
    );
    assert_eq!(project.read("kept.txt").as_deref(), Some("mine\n"));
    assert_eq!(project.undone(), []);
    project.undo(Some(1));
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
    assert_eq!(project.read("new.txt"), None);
    assert_eq!(project.undone().len(), 1);
}

#[test]
fn a_file_already_back_is_not_named() {
    let mut project = edited();
    project.root.file("kept.txt", "one\n");
    fs::remove_file(project.root.join("new.txt")).unwrap();
    project.undo(None);
    assert_eq!(project.asked(), Vec::<String>::new());
    let [undone] = project.undone().try_into().unwrap();
    assert_eq!((undone.restored, undone.deleted), (vec![], vec![]));
}

#[test]
fn a_formatter_run_inside_the_turn_is_undone_with_its_file_and_counted() {
    let mut backend = shell::Backend::default();
    let root_file = Arc::new(Mutex::new(None::<PathBuf>));
    let target = Arc::clone(&root_file);
    backend.effect = Arc::new(move |_| {
        if let Some(path) = target.lock().unwrap().as_ref() {
            fs::write(path, "two, formatted\n").unwrap();
        }
    });
    let mut project = Project::with_shell(
        &[("kept.txt", "one\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            calls(&[("s", "shell", r#"{"command":"ls"}"#)]),
            reply("Done."),
        ],
        Some(backend),
    );
    *root_file.lock().unwrap() = Some(project.root.join("kept.txt"));
    project.say("change and format");
    assert_eq!(
        project.read("kept.txt").as_deref(),
        Some("two, formatted\n")
    );
    project.undo(None);
    assert_eq!(project.asked(), Vec::<String>::new());
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
    assert_eq!(project.undone()[0].commands, 1);
}

#[test]
fn a_missing_copy_is_named_and_left_and_the_next_undo_reaches_the_turn_before() {
    let mut project = Project::new(
        &[("kept.txt", "one\n"), ("other.txt", "a\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            reply("Done."),
            read("other.txt"),
            edit("other.txt", "a", "b"),
            reply("Done."),
        ],
    );
    project.say("first");
    project.say("second");
    for copy in fs::read_dir(project.store.session_dir().join("undo")).unwrap() {
        let copy = copy.unwrap().path();
        if fs::read_to_string(&copy).unwrap() == "a\n" {
            fs::remove_file(copy).unwrap();
        }
    }
    project.undo(None);
    let [undone] = project.undone().try_into().unwrap();
    assert_eq!(
        undone.skipped,
        ["other.txt (what it held before wasn't kept)"]
    );
    assert_eq!(project.read("other.txt").as_deref(), Some("b\n"));
    project.undo(None);
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
}

#[test]
fn a_turn_whose_end_was_not_recorded_asks_first() {
    let mut project = edited();
    project
        .session
        .records
        .retain(|record| !matches!(record.body, RecordBody::TurnFiles(TurnFiles { .. })));
    project.undo(None);
    let [asked] = project.asked().try_into().unwrap();
    assert!(asked.contains("Its end wasn't recorded"), "{asked}");
    assert!(asked.contains("kept.txt   will be restored"), "{asked}");
    assert!(
        asked.contains("new.txt   created by the turn; will be deleted"),
        "{asked}"
    );
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
}

#[test]
fn undo_waits_for_the_turn_to_stop() {
    let mut project = edited();
    project
        .session
        .handle(
            Inbound::Command(Command::Undo { confirmed: None }),
            Some(&CancellationToken::new()),
        )
        .unwrap();
    assert_eq!(
        project.errors(),
        ["Stop the turn first (Ctrl+C), then /undo."]
    );
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
}

#[test]
fn a_file_that_cannot_be_read_now_leaves_the_turn_undoable_and_tells_the_model_the_rest() {
    let mut project = edited();
    let undo = project.store.session_dir().join("undo");
    let copy = fs::read_dir(&undo).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(&copy).unwrap();
    fs::create_dir(&copy).unwrap();
    project.undo(None);
    let [partly] = project.undone().try_into().unwrap();
    assert_eq!(partly.deleted, ["new.txt"]);
    assert_eq!(partly.restored, Vec::<String>::new());
    let [failed] = partly.failed.try_into().unwrap();
    assert!(failed.starts_with("kept.txt ("), "{failed}");
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
    fs::remove_dir(&copy).unwrap();
    fs::write(&copy, "one\n").unwrap();
    project.undo(None);
    let undone = project.undone();
    assert_eq!(undone.len(), 2);
    assert_eq!(
        (undone[1].turn, &undone[1].restored),
        (1, &vec!["kept.txt".to_owned()])
    );
    assert_eq!(undone[1].failed, Vec::<String>::new());
    assert_eq!(project.read("kept.txt").as_deref(), Some("one\n"));
    project.say("go on");
    let request = project.provider.requests().pop().unwrap();
    let notes = &request.messages.last().unwrap().content;
    assert_eq!(notes.len(), 2, "both undos are told: {notes:?}");
}

#[test]
fn a_file_unreadable_when_the_turn_ended_asks_before_it_is_put_back() {
    let mut backend = shell::Backend::default();
    let target = Arc::new(Mutex::new(None::<PathBuf>));
    let replaced = Arc::clone(&target);
    backend.effect = Arc::new(move |_| {
        if let Some(path) = replaced.lock().unwrap().as_ref() {
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
        }
    });
    let mut project = Project::with_shell(
        &[("kept.txt", "one\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            calls(&[("s", "shell", r#"{"command":"ls"}"#)]),
            reply("Done."),
        ],
        Some(backend),
    );
    *target.lock().unwrap() = Some(project.root.join("kept.txt"));
    project.say("change it");
    fs::remove_dir(project.root.join("kept.txt")).unwrap();
    project.undo(None);
    let [asked] = project.asked().try_into().unwrap();
    assert!(
        asked.contains("kept.txt   deleted; will come back"),
        "{asked}"
    );
    assert_eq!(project.read("kept.txt"), None);
}

#[test]
fn an_answer_about_a_turn_that_is_no_longer_the_newest_undoes_nothing() {
    let mut project = Project::new(
        &[("kept.txt", "one\n")],
        vec![
            read("kept.txt"),
            edit("kept.txt", "one", "two"),
            reply("Done."),
            write("later.txt", "queued work"),
            reply("Done."),
        ],
    );
    project.say("first");
    project.root.file("kept.txt", "mine\n");
    project.undo(None);
    assert_eq!(project.asked().len(), 1, "it asks about turn 1");
    project.say("queued before the answer");
    project.undo(Some(1));
    assert_eq!(
        project.errors(),
        ["That question was about another turn, so nothing was undone; run /undo again."]
    );
    assert_eq!(project.read("later.txt").as_deref(), Some("queued work"));
    assert_eq!(project.read("kept.txt").as_deref(), Some("mine\n"));
    assert_eq!(project.undone(), []);
}

#[cfg(unix)]
#[test]
fn an_older_sessions_edit_undoes_with_each_files_own_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let mut project = Project::new(
        &[("run.sh", "#!/bin/sh\n"), ("secret.txt", "one\n")],
        vec![
            read("run.sh"),
            edit("run.sh", "sh", "bash"),
            read("secret.txt"),
            edit("secret.txt", "one", "two"),
            reply("Done."),
        ],
    );
    let (script, secret) = (project.root.join("run.sh"), project.root.join("secret.txt"));
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    project.say("change the files");
    // An older session kept bytes only, its copies with default permissions.
    let copies = fs::read_dir(
        project
            .store
            .0
            .join(project.session.writer.session().to_string())
            .join("undo"),
    )
    .unwrap()
    .flatten()
    .map(|entry| entry.path())
    .collect::<Vec<_>>();
    assert_eq!(copies.len(), 2);
    for copy in &copies {
        fs::set_permissions(copy, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let Project {
        root,
        store,
        session,
        ..
    } = project;
    let id = session.writer.session();
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let mut setup = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let mut resumed = Session::resume(opened, setup, Box::new(|_| {})).unwrap();
    resumed
        .handle(Inbound::Command(Command::Undo { confirmed: None }), None)
        .unwrap();
    assert_eq!(fs::read_to_string(&script).unwrap(), "#!/bin/sh\n");
    assert_eq!(mode(&script), 0o755);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "one\n");
    assert_eq!(mode(&secret), 0o600);
}

#[test]
fn a_fork_has_none_of_the_originals_turns_to_undo_and_the_original_keeps_them() {
    let mut project = edited();
    project.session.fork(None).unwrap();
    let fork = project
        .events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event.kind {
            EventKind::Forked { fork, .. } => Some(fork),
            _ => None,
        })
        .unwrap();
    let opened = crate::record::open(&project.store.0, fork, Arc::new(Redactor::new())).unwrap();
    let mut setup = setup(Arc::new(FakeProvider::new(Vec::new())), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&project.root, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let refused = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&refused);
    let mut forked = Session::resume(
        opened,
        setup,
        Box::new(move |event: Event| {
            if let EventKind::Record(appended) = event.kind
                && let RecordBody::Error(error) = appended.record.body
            {
                sink.lock().unwrap().push(error.message);
            }
        }),
    )
    .unwrap();
    forked.undo(None, false).unwrap();
    assert_eq!(*refused.lock().unwrap(), ["Nothing to undo."]);
    assert_eq!(project.read("kept.txt").as_deref(), Some("two\n"));
    project.undo(None);
    assert_eq!(
        project.read("kept.txt").as_deref(),
        Some("one\n"),
        "the original undoes its turn"
    );
}
