//! What a typed path attaches in a session: a named file's text, or an
//! image, goes after the input; typed paths need no approval, and
//! secret-excluded or piped ones attach nothing.

use std::fs;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tokio::sync::mpsc;

use super::*;
use crate::frontend::Command;
use crate::provider::ImageKind;
use crate::record::{FileAttached, ImageAttached};
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// Submits `text` from `source` in a workspace holding `notes.md` and
/// `.env`, beside an `outside.txt`, and returns the records and the first
/// request's messages.
fn attached(text: &str, source: InputSource) -> (Vec<RecordBody>, Vec<ContentBlock>) {
    attached_by(FakeProvider::new(vec![reply("done")]), text, source)
}

/// A PNG's first bytes, then a little of anything.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

/// As [`attached`], to `provider`'s model, with the images `shot.png`, a
/// fake `fake.png`, a too large `huge.jpg` and an excluded `.env.png`.
fn attached_by(
    provider: FakeProvider,
    text: &str,
    source: InputSource,
) -> (Vec<RecordBody>, Vec<ContentBlock>) {
    let root = Scratch::new();
    root.file("work/notes.md", "plan\n");
    root.file("work/.env", "KEY=1\n");
    root.file("outside.txt", "far\n");
    fs::write(root.join("work/shot.png"), PNG).unwrap();
    fs::write(root.join("work/.env.png"), PNG).unwrap();
    root.file("work/fake.png", "text\n");
    let mut huge = vec![0xFF, 0xD8, 0xFF];
    huge.resize(3_750_001, 0);
    fs::write(root.join("work/huge.jpg"), huge).unwrap();
    let provider = Arc::new(provider);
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
    // Read once the turn started, so the interface shows it as work.
    let started = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::TurnStarted(_)));
    let first = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::FileAttached(_)));
    assert!(started.is_some() && started < first);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.message.contains("@.env was not attached: it is excluded")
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
fn text_from_exec_or_piped_in_attaches_nothing() {
    for source in [InputSource::ExecArg, InputSource::Stdin] {
        let (bodies, content) = attached("see @notes.md", source);
        assert!(
            !bodies
                .iter()
                .any(|body| matches!(body, RecordBody::FileAttached(_))),
            "{source:?}"
        );
        assert_eq!(content.len(), 1, "{source:?}");
    }
}

#[test]
fn a_cancelled_turn_attaches_nothing_and_reports_nothing() {
    let root = Scratch::new();
    root.file("work/notes.md", "plan\n");
    let store = Store::new();
    let mut setup = setup(Arc::new(FakeProvider::new(Vec::new())), &PLAIN);
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root.join("work"), &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    let mut session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
    session
        .submit("see @notes.md".to_owned(), InputSource::Tui)
        .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    block_on(session.run_turn(&cancel)).unwrap();
    let bodies = files::bodies_of(&store);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::FileAttached(_) | RecordBody::Error(_)))
    );
}

fn errors(bodies: &[RecordBody]) -> Vec<&str> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) => Some(error.message.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_typed_image_path_attaches_the_image_for_a_model_that_takes_images() {
    let text = "what is in shot.png and @shot.png, fake.png, huge.jpg, .env.png and gone.png?";
    let (bodies, content) = attached_by(
        FakeProvider::seeing(vec![reply("done")]),
        text,
        InputSource::Tui,
    );
    let images: Vec<&ImageAttached> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ImageAttached(attached) => Some(attached),
            _ => None,
        })
        .collect();
    let [shot] = &images[..] else {
        panic!("expected one image, got {images:?}");
    };
    assert_eq!(
        (shot.path.as_str(), shot.kind),
        ("shot.png", ImageKind::Png)
    );
    assert_eq!(STANDARD.decode(&shot.data).unwrap(), PNG);
    assert_eq!(
        content[1..],
        [ContentBlock::Image {
            kind: ImageKind::Png,
            data: shot.data.clone()
        }]
    );
    let errors = errors(&bodies);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors[0].starts_with("fake.png was not attached: it is not a PNG"));
    assert!(errors[1].starts_with("huge.jpg was not attached: it is larger than the 3.75 MB"));
    assert!(errors[2].starts_with(".env.png was not attached: it is excluded"));
}

#[test]
fn an_image_for_a_model_that_takes_none_is_refused_and_never_sent() {
    let (bodies, content) = attached("look at shot.png", InputSource::Tui);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::ImageAttached(_)))
    );
    assert_eq!(
        errors(&bodies),
        ["shot.png was not attached: this model takes no images"]
    );
    assert_eq!(content.len(), 1);
    let (bodies, _) = attached_by(
        FakeProvider::seeing(vec![reply("done")]),
        "look at shot.png",
        InputSource::ExecArg,
    );
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::ImageAttached(_)))
    );
}
