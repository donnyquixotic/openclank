//! An MCP server's tool in a session: offered under its name, asking in
//! every mode unless your allow rule names it, always asking in read mode
//! mode, refused by a deny rule, and saying a stopped call may still take
//! effect.

use std::path::Path;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::permissions::{Decision, Rule, RuleFiles, Rules};
use crate::provider::ToolSpec;
use crate::record::{ApprovalRequested, JsonObject, ToolOutcome, ToolStatus};
use crate::redact::MARKER;
use crate::scratch::Scratch;
use crate::tools::mcp::{McpError, McpResult, McpServers};
use crate::tools::{Stop, Stopped};
use crate::workspace::Workspace;

const TOOL: &str = "mcp__github__search";

/// Servers with these tools, answering each call as `answer` says and
/// keeping the arguments it was called with.
pub(super) struct FakeServers {
    tools: Vec<ToolSpec>,
    answer: fn() -> Result<McpResult, McpError>,
    called: Mutex<Vec<String>>,
}

impl McpServers for FakeServers {
    fn tools(&self) -> Vec<ToolSpec> {
        self.tools.clone()
    }

    fn call(&self, name: &str, args: &JsonObject, _stop: &Stop) -> Result<McpResult, McpError> {
        self.called.lock().unwrap().push(format!(
            "{name} {}",
            serde_json::Value::Object(args.clone())
        ));
        (self.answer)()
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the answer every fake server gives has the call's type"
)]
pub(super) fn found() -> Result<McpResult, McpError> {
    Ok(McpResult {
        text: "Three issues.".to_owned(),
        failed: false,
    })
}

/// What a turn calling the tool once came to.
struct Turned {
    outcome: ToolOutcome,
    prompts: Vec<ApprovalRequested>,
    called: Vec<String>,
    /// The tool names the first request offered.
    offered: Vec<String>,
    store: Store,
}

/// One turn in `mode` calling [`TOOL`] once, with `rules`, a prompt
/// answered `answer`, and `rule_files` for "always".
fn call(
    mode: PermissionMode,
    rules: Rules,
    answer: PromptAnswer,
    servers: FakeServers,
    rule_files: Option<RuleFiles>,
) -> Turned {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("c0", &servers.tools[0].name, r#"{"query":"bug"}"#)]),
        reply("done"),
    ]));
    let servers = Arc::new(servers);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = mode;
    setup.mcp = Some(Arc::clone(&servers) as Arc<dyn McpServers>);
    setup.rule_files = rule_files;
    setup.rules = rules;
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            match &appended.record.body {
                RecordBody::ApprovalRequested(requested) => {
                    let op = requested.op;
                    sender
                        .try_send(Command::Answer {
                            session: None,
                            op,
                            answer,
                        })
                        .ok();
                }
                RecordBody::TurnFinished(_) => {
                    sender.try_send(Command::Quit).ok();
                }
                _ => {}
            }
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let bodies = files::bodies_of(&store);
    let prompts = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ApprovalRequested(requested) => Some(requested.clone()),
            _ => None,
        })
        .collect();
    let outcome = bodies
        .into_iter()
        .find_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .unwrap();
    let offered = provider.requests()[0]
        .tools
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    let called = servers.called.lock().unwrap().clone();
    Turned {
        outcome,
        prompts,
        called,
        offered,
        store,
    }
}

fn servers(answer: fn() -> Result<McpResult, McpError>) -> FakeServers {
    named(TOOL, answer)
}

/// A server whose one tool is `name`.
pub(super) fn named(name: &str, answer: fn() -> Result<McpResult, McpError>) -> FakeServers {
    serving(&[name], answer)
}

/// Servers whose tools are `names`.
pub(super) fn serving(names: &[&str], answer: fn() -> Result<McpResult, McpError>) -> FakeServers {
    FakeServers {
        tools: names
            .iter()
            .map(|name| ToolSpec {
                name: (*name).to_owned(),
                description: "Searches GitHub.".to_owned(),
                parameters: serde_json::from_str(r#"{"type":"object"}"#).unwrap(),
            })
            .collect(),
        answer,
        called: Mutex::default(),
    }
}

/// The rules `listed` gives.
fn rules(listed: &[(Decision, &str)]) -> Rules {
    let mut rules = Rules::default();
    rules.extend(
        listed
            .iter()
            .map(|(decision, text)| Rule::parse(*decision, text, Path::new("rules.toml")).unwrap()),
    );
    rules
}

#[test]
fn a_servers_tool_is_offered_and_asks_in_every_mode_auto_included() {
    for mode in [
        PermissionMode::Read,
        PermissionMode::Ask,
        PermissionMode::Allow,
        PermissionMode::Auto,
    ] {
        let called = call(mode, rules(&[]), PromptAnswer::Yes, servers(found), None);
        assert!(called.offered.contains(&TOOL.to_owned()), "{mode:?}");
        assert_eq!(called.prompts.len(), 1, "{mode:?}");
        assert!(called.prompts[0].display.starts_with(TOOL), "{mode:?}");
        assert_eq!(called.called, [format!("{TOOL} {{\"query\":\"bug\"}}")]);
        assert_eq!(called.outcome.status, ToolStatus::Ok);
    }
}

#[test]
fn a_no_calls_nothing() {
    let called = call(
        PermissionMode::Ask,
        rules(&[]),
        PromptAnswer::No,
        servers(found),
        None,
    );
    assert_eq!(called.called, Vec::<String>::new());
    assert_eq!(called.outcome.status, ToolStatus::Denied);
}

#[test]
fn an_allow_rule_for_the_tool_or_its_server_removes_the_prompt_but_not_in_read_only() {
    for rule in [TOOL, "mcp__github"] {
        let called = call(
            PermissionMode::Auto,
            rules(&[(Decision::Allow, rule)]),
            PromptAnswer::No,
            servers(found),
            None,
        );
        assert_eq!(called.prompts.len(), 0, "{rule}");
        assert_eq!(called.called.len(), 1, "{rule}");
        let read_only = call(
            PermissionMode::Read,
            rules(&[(Decision::Allow, rule)]),
            PromptAnswer::No,
            servers(found),
            None,
        );
        assert_eq!(read_only.prompts.len(), 1, "{rule}");
    }
    let other = call(
        PermissionMode::Auto,
        rules(&[(Decision::Allow, "mcp__git")]),
        PromptAnswer::No,
        servers(found),
        None,
    );
    assert_eq!(other.prompts.len(), 1, "a rule names a whole server only");
}

#[test]
fn always_is_offered_for_the_whole_server_except_in_read_only() {
    let scratch = Scratch::new();
    let files = || {
        let workspace = Workspace::open(&scratch, &[]).unwrap();
        Some(RuleFiles::new(&workspace, None, &scratch.join("data")))
    };
    let ask = call(
        PermissionMode::Ask,
        rules(&[]),
        PromptAnswer::No,
        servers(found),
        files(),
    );
    assert_eq!(ask.prompts[0].always, ["mcp__github"]);
    let read_only = call(
        PermissionMode::Read,
        rules(&[]),
        PromptAnswer::No,
        servers(found),
        files(),
    );
    assert_eq!(read_only.prompts[0].always, Vec::<String>::new());
}

#[test]
fn a_deny_or_ask_rule_wins_over_an_allow_rule() {
    let denied = call(
        PermissionMode::Auto,
        rules(&[(Decision::Allow, TOOL), (Decision::Deny, "mcp__github")]),
        PromptAnswer::Yes,
        servers(found),
        None,
    );
    assert_eq!(denied.outcome.status, ToolStatus::Denied);
    assert_eq!(denied.called, Vec::<String>::new());
    let asked = call(
        PermissionMode::Auto,
        rules(&[(Decision::Allow, TOOL), (Decision::Ask, TOOL)]),
        PromptAnswer::Yes,
        servers(found),
        None,
    );
    assert_eq!(asked.prompts.len(), 1);
}

#[test]
fn a_stopped_call_says_it_may_still_take_effect_and_a_failure_says_why() {
    let stopped = call(
        PermissionMode::Auto,
        rules(&[(Decision::Allow, TOOL)]),
        PromptAnswer::Yes,
        servers(|| Err(McpError::Stopped(Stopped::TimedOut))),
        None,
    );
    assert_eq!(stopped.outcome.status, ToolStatus::Timeout);
    assert!(stopped.outcome.result.contains("may still take effect"));
    let failed = call(
        PermissionMode::Auto,
        rules(&[(Decision::Allow, TOOL)]),
        PromptAnswer::Yes,
        servers(|| Err(McpError::Failed("github exited".to_owned()))),
        None,
    );
    assert_eq!(failed.outcome.status, ToolStatus::Error);
    assert!(failed.outcome.result.contains("github exited"));
}

#[test]
fn always_saves_the_tools_rule_so_its_next_call_does_not_ask() {
    let store = Store::new();
    let scratch = Scratch::new();
    let workspace = Workspace::open(&scratch, &[]).unwrap();
    let files = RuleFiles::new(&workspace, None, &scratch.join("data"));
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("c0", TOOL, "{}"), ("c1", TOOL, "{}")]),
        reply("done"),
    ]));
    let servers = Arc::new(servers(found));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = PermissionMode::Ask;
    setup.mcp = Some(Arc::clone(&servers) as Arc<dyn McpServers>);
    setup.rule_files = Some(files.clone());
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            match &appended.record.body {
                RecordBody::ApprovalRequested(requested) => {
                    let rules = TOOL.to_owned();
                    sender
                        .try_send(Command::AnswerAlways {
                            session: None,
                            op: requested.op,
                            rules,
                        })
                        .ok();
                }
                RecordBody::TurnFinished(_) => {
                    sender.try_send(Command::Quit).ok();
                }
                _ => {}
            }
        }
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let prompts = files::bodies_of(&store)
        .iter()
        .filter(|body| matches!(body, RecordBody::ApprovalRequested(_)))
        .count();
    assert_eq!(prompts, 1);
    assert_eq!(servers.called.lock().unwrap().len(), 2);
    assert!(
        files
            .load()
            .matching_tool(Decision::Allow, &servers.tools[0].name)
            .is_some()
    );
}

#[test]
fn a_rule_names_one_tool_exactly_or_one_whole_server() {
    for (rule, tool, prompts) in [
        (TOOL, "mcp__github__search__delete", 1),
        ("mcp__git", TOOL, 1),
        ("mcp__github", "mcp__github__search__delete", 0),
    ] {
        let called = call(
            PermissionMode::Auto,
            rules(&[(Decision::Allow, rule)]),
            PromptAnswer::No,
            named(tool, found),
            None,
        );
        assert_eq!(called.prompts.len(), prompts, "{rule} and {tool}");
    }
}

#[test]
fn a_rule_last_read_from_a_file_that_broke_since_still_decides() {
    let config = "repo/.openclank/config.toml";
    for (ask, prompts) in [("", 0), ("ask = [\"mcp__github\"]\n", 1)] {
        let scratch = Scratch::new();
        scratch.file("config/rules.toml", "allow = [\"mcp__github\"]\n");
        scratch.file(config, ask);
        let workspace = Workspace::open(&scratch.join("repo"), &[]).unwrap();
        let files = RuleFiles::new(
            &workspace,
            Some(&scratch.join("config")),
            &scratch.join("data"),
        );
        let loaded = files.load();
        // Both break before the turn starts and reads them again.
        scratch.file("config/rules.toml", "allow = [\n");
        scratch.file(config, "ask = [\n");
        let called = call(
            PermissionMode::Auto,
            loaded,
            PromptAnswer::No,
            servers(found),
            Some(files),
        );
        assert_eq!(called.prompts.len(), prompts, "{ask}");
    }
}

#[test]
fn a_long_result_shows_its_start_and_end_redacted_and_saves_the_whole() {
    let allowed = || rules(&[(Decision::Allow, TOOL)]);
    let short = call(
        PermissionMode::Auto,
        allowed(),
        PromptAnswer::Yes,
        servers(found),
        None,
    );
    assert_eq!(short.outcome.result, "Three issues.");
    // A known key across where the start ends, and three-byte characters
    // across where the end begins.
    let called = call(
        PermissionMode::Auto,
        allowed(),
        PromptAnswer::Yes,
        servers(|| {
            Ok(McpResult {
                text: format!("{}ab{KNOWN}{}z", "€".repeat(4_999), "€".repeat(10_000)),
                failed: false,
            })
        }),
        None,
    );
    let op = called.outcome.op;
    let euros = "€".repeat(4_999);
    assert_eq!(
        called.outcome.result,
        format!(
            "The whole output is saved; read_output with id {op} reads any part of it.\n{euros}ab[\n[15023 bytes of output omitted]\n{euros}z"
        )
    );
    let saved = called.store.session_dir().join(format!("output/{op}.txt"));
    assert_eq!(
        std::fs::read_to_string(saved).unwrap(),
        format!("{euros}ab{MARKER}{}z", "€".repeat(10_000))
    );
}
