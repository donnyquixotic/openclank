//! `/diff` in a session: it runs Git between turns and shows the working
//! tree's changes without a model call or a record.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::permissions::Exclusions;
use crate::redact::MARKER;
use crate::session::diff::tests::run;
use crate::workspace::Workspace;

/// Asks for the diff in a new repository holding `files`, and returns what
/// `/diff` showed, the records and the provider.
fn diff_shown(files: &[(&str, &str)]) -> (Vec<String>, Vec<RecordBody>, Arc<FakeProvider>) {
    let root = Scratch::new();
    run(&root, &["init", "--quiet"]);
    for (name, text) in files {
        root.file(name, text);
    }
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root, &[]).unwrap(),
        None,
        &Exclusions::default(),
        Arc::default(),
    )));
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::ShowDiff).unwrap();
    // The closed channel ends the session once nothing else is waiting.
    drop(sender);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let sink = move |event: Event| {
        if let EventKind::Diff(text) = event.kind {
            seen.lock().unwrap().push(text);
        }
    };
    let session =
        Session::start(writer_knowing(&store, &["sk-typed"]), setup, Box::new(sink)).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    let shown = shown.lock().unwrap().clone();
    (shown, files::bodies_of(&store), provider)
}

#[test]
fn the_diff_is_shown_redacted_without_a_model_call_or_a_record() {
    let (shown, bodies, provider) = diff_shown(&[("env.txt", "KEY=sk-typed\n")]);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains(&format!("+KEY={MARKER}\n")), "{shown:?}");
    assert!(!shown[0].contains("sk-typed"), "{shown:?}");
    assert_eq!(provider.requests(), []);
    assert!(
        bodies.iter().all(|body| !matches!(
            body,
            RecordBody::CommandStarted(_) | RecordBody::CommandRan(_) | RecordBody::UserInput(_)
        )),
        "{bodies:?}"
    );
}

#[test]
fn a_clean_working_tree_shows_no_changes() {
    let (shown, ..) = diff_shown(&[]);
    assert_eq!(shown, ["No changes."]);
}
