//! `/diff` in a session: it runs between turns through the command backend
//! and shows the working tree's changes without a model call or a record.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::redact::MARKER;
use crate::tools::command::Shell;

/// Asks for the diff, with the backend printing `output`, and returns what
/// `/diff` showed, the commands that ran, the records and the provider.
fn diff_shown(output: &str) -> (Vec<String>, Vec<String>, Vec<RecordBody>, Arc<FakeProvider>) {
    diff_shown_in(Shell::Posix, output)
}

/// [`diff_shown`], with the backend running commands in `kind`.
fn diff_shown_in(
    kind: Shell,
    output: &str,
) -> (Vec<String>, Vec<String>, Vec<RecordBody>, Arc<FakeProvider>) {
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let store = Store::new();
    let mut backend = shell::Backend::default();
    backend.shell = kind;
    backend.output = output.as_bytes().to_vec();
    let ran = Arc::clone(&backend.ran);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(backend));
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
    let ran = ran.lock().unwrap().clone();
    (shown, ran, files::bodies_of(&store), provider)
}

#[test]
fn the_diff_is_shown_redacted_without_a_model_call_or_a_record() {
    let (shown, ran, bodies, provider) = diff_shown("+KEY=sk-typed\n");
    assert_eq!(shown, [format!("+KEY={MARKER}\n")]);
    assert_eq!(ran, [crate::session::diff::DIFF_SCRIPT]);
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
fn powershell_runs_its_own_script() {
    for kind in [Shell::PowerShell, Shell::WindowsPowerShell] {
        let (_, ran, ..) = diff_shown_in(kind, "");
        assert_eq!(ran, [crate::session::diff::DIFF_SCRIPT_POWERSHELL]);
    }
}

#[test]
fn a_clean_working_tree_shows_no_changes() {
    let (shown, ..) = diff_shown("");
    assert_eq!(shown, ["No changes."]);
}
