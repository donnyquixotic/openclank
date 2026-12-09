//! `web_fetch` in a session: which hosts ask, what the model gets back, and
//! that a refused or denied fetch never reaches the fetcher.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Permissions, PromptAnswer};
use crate::permissions::RuleFiles;
use crate::record::{ToolOutcome, ToolStatus};
use crate::scratch::Scratch;
use crate::tools::web_fetch::{FetchError, Fetched, Fetcher, Page};
use crate::tools::{Stop, Stopped};
use crate::workspace::Workspace;

/// Answers every fetch with the same page, keeping the URLs it was asked
/// for; a fetch of `/slow` reaches its time limit instead.
#[derive(Default)]
pub(super) struct FakeFetcher {
    asked: Mutex<Vec<String>>,
}

impl Fetcher for FakeFetcher {
    fn fetch(&self, url: &url::Url, _stop: &Stop) -> Result<Fetched, FetchError> {
        self.asked.lock().unwrap().push(url.to_string());
        if url.path() == "/slow" {
            return Err(FetchError::Stopped(Stopped::TimedOut));
        }
        Ok(Fetched::Page(Page {
            url: url.clone(),
            text: "The page.".to_owned(),
            cut: false,
        }))
    }
}

/// How a test answers a prompt.
enum Reply {
    Answer(PromptAnswer),
    /// "Always", naming what to save.
    Always(&'static str),
}

/// What a turn of fetches came to.
struct Turned {
    outcomes: Vec<ToolOutcome>,
    prompts: usize,
    /// The URLs the fetcher was asked for.
    asked: Vec<String>,
    /// What `/permissions` showed once the turn ended.
    permissions: Vec<Permissions>,
}

/// One turn fetching each of `urls`, each prompt answered with the next of
/// `replies`; a headless turn cannot ask. With `rule_files`, "always" is
/// offered and saves there.
fn turn(
    urls: &[&str],
    ending: Ending,
    rule_files: Option<RuleFiles>,
    replies: Vec<Reply>,
) -> Turned {
    turn_in(PermissionMode::ReadOnly, urls, ending, rule_files, replies)
}

/// [`turn`] in `mode`.
fn turn_in(
    mode: PermissionMode,
    urls: &[&str],
    ending: Ending,
    rule_files: Option<RuleFiles>,
    replies: Vec<Reply>,
) -> Turned {
    let store = Store::new();
    let args: Vec<(String, String)> = urls
        .iter()
        .enumerate()
        .map(|(index, url)| (format!("c{index}"), format!(r#"{{"url":"{url}"}}"#)))
        .collect();
    let script: Vec<(&str, &str, &str)> = args
        .iter()
        .map(|(id, args)| (id.as_str(), "web_fetch", args.as_str()))
        .collect();
    let provider = Arc::new(FakeProvider::new(vec![calls(&script), reply("done")]));
    let fetcher = Arc::new(FakeFetcher::default());
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = mode;
    setup.fetcher = Some(Arc::clone(&fetcher) as Arc<dyn Fetcher>);
    setup.rule_files = rule_files;
    let (sender, commands) = mpsc::channel(8);
    let replies = Mutex::new(replies.into_iter());
    // A refused answer leaves its prompt open, so the next reply goes to it.
    let open = Mutex::new(None);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let showing = Arc::clone(&shown);
    let sink = move |event: Event| {
        let appended = match &event.kind {
            EventKind::Record(appended) => appended,
            EventKind::Permissions(permissions) => {
                showing.lock().unwrap().push(permissions.clone());
                return;
            }
            _ => return,
        };
        let op = match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => requested.op,
            RecordBody::Error(_) => match *open.lock().unwrap() {
                Some(op) => op,
                None => return,
            },
            RecordBody::ApprovalAnswered(_) => {
                *open.lock().unwrap() = None;
                return;
            }
            RecordBody::TurnFinished(_) => {
                sender.try_send(Command::ShowPermissions).ok();
                sender.try_send(Command::Quit).ok();
                return;
            }
            _ => return,
        };
        *open.lock().unwrap() = Some(op);
        // A headless prompt is recorded and denied without an answer.
        let command = match replies.lock().unwrap().next() {
            Some(Reply::Answer(answer)) => Command::Answer {
                session: None,
                op,
                answer,
            },
            Some(Reply::Always(rules)) => Command::AnswerAlways {
                session: None,
                op,
                rules: rules.to_owned(),
            },
            None => return,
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
    let outcomes = bodies
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect();
    let asked = fetcher.asked.lock().unwrap().clone();
    let permissions = shown.lock().unwrap().clone();
    Turned {
        outcomes,
        prompts,
        asked,
        permissions,
    }
}

/// One turn fetching `url`, without rules files. Returns the outcome, how
/// many prompts there were, and the URLs fetched.
fn fetch(
    url: &str,
    ending: Ending,
    answers: Vec<PromptAnswer>,
) -> (ToolOutcome, usize, Vec<String>) {
    let replies = answers.into_iter().map(Reply::Answer).collect();
    let mut turned = turn(&[url], ending, None, replies);
    (turned.outcomes.remove(0), turned.prompts, turned.asked)
}

/// Rules files for a workspace in `scratch`, with no global file.
fn rule_files(scratch: &Scratch) -> RuleFiles {
    let workspace = Workspace::open(scratch, &[]).unwrap();
    RuleFiles::new(&workspace, None, &scratch.join("data"))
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
fn a_fetch_stopped_at_its_limit_says_the_limit() {
    let (outcome, _, _) = fetch("https://docs.rs/slow", Ending::Interactive, vec![]);
    assert_eq!(outcome.status, ToolStatus::Timeout);
    assert_eq!(
        outcome.result,
        "web_fetch was stopped at its 60-second limit."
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

#[test]
fn always_saves_the_host_so_the_next_fetch_of_it_does_not_ask() {
    let scratch = Scratch::new();
    let files = rule_files(&scratch);
    let urls = [
        "https://example.com/a",
        "https://example.com/b",
        "https://other.example/",
    ];
    let replies = vec![
        Reply::Always("example.com"),
        Reply::Answer(PromptAnswer::No),
        // A spare, so a fetch that wrongly asks fails at once.
        Reply::Answer(PromptAnswer::No),
    ];
    let turned = turn(&urls, Ending::Interactive, Some(files.clone()), replies);
    assert_eq!(turned.prompts, 2);
    assert_eq!(
        turned.asked,
        ["https://example.com/a", "https://example.com/b"]
    );
    let saved = std::fs::read_to_string(files.project()).unwrap();
    assert_eq!(saved, "fetch = [\"example.com\"]\n");
    let listed = turned.permissions[0].rules.last().unwrap();
    assert_eq!(listed.rule, "web_fetch from example.com");
    assert_eq!(
        listed.source.as_deref(),
        Some(files.project().to_str().unwrap())
    );
    // A prompt would be answered no, so a fetch that asks fails at once.
    let no = vec![Reply::Answer(PromptAnswer::No)];
    let next = turn(
        &["https://example.com/c"],
        Ending::Interactive,
        Some(files),
        no,
    );
    assert_eq!((next.prompts, next.outcomes[0].status), (0, ToolStatus::Ok));
}

#[test]
fn always_naming_another_host_is_refused_and_the_prompt_stays_open() {
    let scratch = Scratch::new();
    let files = rule_files(&scratch);
    let replies = vec![
        Reply::Always("evil.example"),
        Reply::Answer(PromptAnswer::No),
    ];
    let turned = turn(
        &["https://example.com/"],
        Ending::Interactive,
        Some(files.clone()),
        replies,
    );
    assert_eq!(turned.outcomes[0].status, ToolStatus::Denied);
    assert!(!files.project().exists());
}

#[test]
fn any_host_in_your_rules_is_fetched_without_asking_in_full_auto_alone() {
    let scratch = Scratch::new();
    std::fs::create_dir_all(scratch.join("config")).unwrap();
    std::fs::write(scratch.join("config/rules.toml"), "fetch = [\"*\"]\n").unwrap();
    let workspace = Workspace::open(&scratch, &[]).unwrap();
    let files = || {
        RuleFiles::new(
            &workspace,
            Some(&scratch.join("config")),
            &scratch.join("data"),
        )
    };
    // A prompt would be answered no, so a fetch that asks fails at once.
    let no = || vec![Reply::Answer(PromptAnswer::No)];
    let url = ["https://example.com/"];
    let full = turn_in(
        PermissionMode::FullAuto,
        &url,
        Ending::Interactive,
        Some(files()),
        no(),
    );
    assert_eq!((full.prompts, full.outcomes[0].status), (0, ToolStatus::Ok));
    let ask = turn_in(
        PermissionMode::Ask,
        &url,
        Ending::Interactive,
        Some(files()),
        no(),
    );
    assert_eq!(
        (ask.prompts, ask.outcomes[0].status),
        (1, ToolStatus::Denied)
    );
}
