//! `web_fetch` in a session: which hosts ask, what the model gets back, and
//! that a refused or denied fetch never reaches the fetcher.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::record::{ToolOutcome, ToolStatus};
use crate::tools::Stop;
use crate::tools::web_fetch::{FetchError, Fetched, Fetcher, Page};

/// Answers every fetch with the same page, keeping the URLs it was asked
/// for.
#[derive(Default)]
struct FakeFetcher {
    asked: Mutex<Vec<String>>,
}

impl Fetcher for FakeFetcher {
    fn fetch(&self, url: &url::Url, _stop: &Stop) -> Result<Fetched, FetchError> {
        self.asked.lock().unwrap().push(url.to_string());
        Ok(Fetched::Page(Page {
            url: url.clone(),
            text: "The page.".to_owned(),
            cut: false,
        }))
    }
}

/// One turn fetching `url`, each prompt answered with the next of
/// `answers`; a headless turn cannot ask. Returns the outcome, how many
/// prompts there were, and the URLs fetched.
fn fetch(
    url: &str,
    ending: Ending,
    answers: Vec<PromptAnswer>,
) -> (ToolOutcome, usize, Vec<String>) {
    let store = Store::new();
    let args = format!(r#"{{"url":"{url}"}}"#);
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("a", "web_fetch", &args)]),
        reply("done"),
    ]));
    let fetcher = Arc::new(FakeFetcher::default());
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = PermissionMode::ReadOnly;
    setup.fetcher = Some(Arc::clone(&fetcher) as Arc<dyn Fetcher>);
    let (sender, commands) = mpsc::channel(8);
    let answers = Mutex::new(answers.into_iter());
    let sink = move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        let command = match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => {
                // A headless prompt is recorded and denied without an answer.
                let Some(answer) = answers.lock().unwrap().next() else {
                    return;
                };
                Command::Answer {
                    op: requested.op,
                    answer,
                }
            }
            RecordBody::TurnFinished(_) => Command::Quit,
            _ => return,
        };
        sender.try_send(command).ok();
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, ending, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    let prompts = bodies
        .iter()
        .filter(|body| matches!(body, RecordBody::ApprovalRequested(_)))
        .count();
    let outcome = bodies
        .into_iter()
        .find_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .unwrap();
    let asked = fetcher.asked.lock().unwrap().clone();
    (outcome, prompts, asked)
}

#[test]
fn a_documentation_host_is_fetched_over_https_without_asking() {
    let (outcome, prompts, asked) = fetch("http://docs.rs/serde", Ending::Interactive, vec![]);
    assert_eq!(prompts, 0);
    assert_eq!(asked, ["https://docs.rs/serde"]);
    assert_eq!(outcome.status, ToolStatus::Ok);
    assert_eq!(
        outcome.result,
        "Fetched https://docs.rs/serde.\n\nThe page."
    );
}

#[test]
fn any_other_host_asks_and_a_no_fetches_nothing() {
    let (outcome, prompts, asked) = fetch(
        "https://example.com/",
        Ending::Interactive,
        vec![PromptAnswer::Yes],
    );
    assert_eq!((prompts, outcome.status), (1, ToolStatus::Ok));
    assert_eq!(asked, ["https://example.com/"]);
    let (outcome, prompts, asked) = fetch(
        "https://example.com/",
        Ending::Interactive,
        vec![PromptAnswer::No],
    );
    assert_eq!((prompts, outcome.status), (1, ToolStatus::Denied));
    assert_eq!(asked, Vec::<String>::new());
}

#[test]
fn a_headless_session_refuses_a_host_that_would_ask() {
    let (outcome, _, asked) = fetch("https://example.com/", Ending::Exec, vec![]);
    assert_eq!(outcome.status, ToolStatus::Denied);
    assert!(
        outcome
            .result
            .ends_with("example.com is not on the documentation list."),
        "{}",
        outcome.result
    );
    assert_eq!(asked, Vec::<String>::new());
}

#[test]
fn localhost_is_refused_before_anything_asks() {
    let (outcome, prompts, asked) = fetch("http://localhost:3000/", Ending::Interactive, vec![]);
    assert_eq!((prompts, outcome.status), (0, ToolStatus::Error));
    assert!(
        outcome.result.contains("refuses localhost"),
        "{}",
        outcome.result
    );
    assert_eq!(asked, Vec::<String>::new());
}
