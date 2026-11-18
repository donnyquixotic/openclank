//! `@path` in a session: a named file's text goes after the input, typed
//! paths need no approval, and secret-excluded or piped ones attach nothing.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::record::FileAttached;
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// Submits `text` from `source` in a workspace holding `notes.md` and
/// `.env`, beside an `outside.txt`, and returns the records and the first
/// request's messages.
fn attached(text: &str, source: InputSource) -> (Vec<RecordBody>, Vec<ContentBlock>) {
    let root = Scratch::new();
    root.file("work/notes.md", "plan\n");
    root.file("work/.env", "KEY=1\n");
    root.file("outside.txt", "far\n");
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let store = Store::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root.join("work"), &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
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
    session.submit(text.to_owned(), source).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let content = provider.requests()[0].messages[0].content.clone();
    (files::bodies_of(&store), content)
}

#[test]
fn named_files_go_after_the_input_and_secrets_and_mentions_do_not() {
    let text = "explain @notes.md @../outside.txt @.env @nobody";
    let (bodies, content) = attached(text, InputSource::Tui);
    let paths: Vec<&str> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::FileAttached(FileAttached { path, .. }) => Some(path.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(paths, ["notes.md", "../outside.txt"]);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.message.contains("@.env is excluded")
    )));
    let texts: Vec<&str> = content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[0], text);
    assert!(texts[1].starts_with("The user attached notes.md:\n") && texts[1].contains("plan"));
    assert!(texts[2].contains("far"), "{}", texts[2]);
}

#[test]
fn piped_input_attaches_nothing() {
    let (bodies, content) = attached("see @notes.md", InputSource::Stdin);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::FileAttached(_)))
    );
    assert_eq!(content.len(), 1);
}
