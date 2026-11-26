//! Your hooks in a session: a refusal before a call, what a hook adds to a
//! result, and `Stop` sending the model back or ending the turn.

use std::collections::VecDeque;

use serde_json::Value;
use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Submission};
use crate::hooks::{DEFAULT_TIMEOUT, Hook, HookExit, HookRunner, Hooks};
use crate::record::{DenyReason, HookResult, InputSource, ToolOutcome, ToolStatus};
use crate::workspace::Workspace;

/// Answers each hook run with the next of its exits, and keeps what each
/// was given.
#[derive(Default)]
struct Runner {
    exits: Mutex<VecDeque<HookExit>>,
    inputs: Mutex<Vec<Value>>,
}

impl HookRunner for Runner {
    fn run(
        &self,
        _command: &str,
        input: &[u8],
        _stop: &crate::tools::Stop,
    ) -> Result<HookExit, String> {
        self.inputs
            .lock()
            .unwrap()
            .push(serde_json::from_slice(input).unwrap());
        Ok(self.exits.lock().unwrap().pop_front().unwrap_or_default())
    }
}

fn exit(code: i32, stdout: &str, stderr: &str) -> HookExit {
    HookExit {
        code: Some(code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

fn hook() -> Hook {
    Hook {
        matcher: None,
        command: "check.sh".to_owned(),
        timeout: DEFAULT_TIMEOUT,
    }
}

/// Runs `replies` with `hooks`, `exits` answering them, from one message,
/// as `exec` would.
fn ran(
    replies: Vec<Vec<Scripted>>,
    hooks: Hooks,
    exits: Vec<HookExit>,
) -> (Vec<RecordBody>, Arc<FakeProvider>, Arc<Runner>) {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(replies));
    let runner = Arc::new(Runner {
        exits: Mutex::new(exits.into()),
        ..Runner::default()
    });
    let root = Scratch::new();
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.shell = Some(Arc::new(shell::Backend::default()));
    setup.files = Some(Arc::new(FileTools::new(
        Workspace::open(&root, &[]).unwrap(),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup.hooks = Arc::new(hooks);
    setup.hook_runner = Some(Arc::clone(&runner) as Arc<dyn HookRunner>);
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::Submit(Submission {
            text: "Clean up.".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    let session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    (files::bodies_of(&store), provider, runner)
}

fn outcomes(bodies: &[RecordBody]) -> Vec<&ToolOutcome> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn a_pre_tool_use_hook_that_exits_two_refuses_the_command_with_its_reason() {
    let hooks = Hooks {
        pre_tool_use: vec![hook()],
        ..Hooks::default()
    };
    let call = serde_json::json!({ "command": "git push --force" }).to_string();
    let (bodies, provider, runner) = ran(
        vec![calls(&[("c1", "shell", &call)]), reply("Understood.")],
        hooks,
        vec![exit(2, "", "no force pushes")],
    );
    let outcome = outcomes(&bodies)[0];
    assert_eq!(outcome.status, ToolStatus::Denied);
    assert_eq!(outcome.reason, Some(DenyReason::Hook));
    assert!(
        outcome.result.ends_with("Its reason: no force pushes"),
        "{}",
        outcome.result
    );
    let input = &runner.inputs.lock().unwrap()[0];
    assert_eq!(input["hook_event_name"], "PreToolUse");
    assert_eq!(input["tool_name"], "Bash");
    assert_eq!(input["tool_input"]["command"], "git push --force");
    assert_eq!(input["tool_use_id"], "c1");
    assert_eq!(provider.requests().len(), 2);
}

#[test]
fn what_a_post_tool_use_hook_adds_reaches_the_model_with_the_result() {
    let hooks = Hooks {
        post_tool_use: vec![hook()],
        ..Hooks::default()
    };
    let call = serde_json::json!({ "command": "echo hi" }).to_string();
    let context = r#"{"hookSpecificOutput":{"additionalContext":"lint: 2 warnings"}}"#;
    let (bodies, provider, _) = ran(
        vec![calls(&[("c1", "shell", &call)]), reply("Done.")],
        hooks,
        vec![exit(0, context, "")],
    );
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::HookRan(ran) if ran.result == HookResult::Added { text: "lint: 2 warnings".to_owned() }
    )));
    let sent = &provider.requests()[1].messages;
    let ContentBlock::ToolResult { text, .. } = &sent.last().unwrap().content[0] else {
        panic!("{sent:?}");
    };
    assert!(text.ends_with("\n\nlint: 2 warnings"), "{text}");
}

#[test]
fn a_stop_hook_sends_the_model_back_and_its_end_wins_over_another_continuing() {
    let hooks = Hooks {
        stop: vec![hook()],
        ..Hooks::default()
    };
    let (bodies, provider, runner) = ran(
        vec![reply("Done, I think."), reply("Now the tests pass.")],
        hooks,
        vec![exit(2, "", "the tests fail"), exit(0, "", "")],
    );
    let inputs: Vec<(InputSource, String)> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::UserInput(input) => Some((input.source, input.text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(inputs[1], (InputSource::Hook, "the tests fail".to_owned()));
    assert_eq!(provider.requests().len(), 2);
    let second = &runner.inputs.lock().unwrap()[1];
    assert_eq!(second["stop_hook_active"], true);
    assert_eq!(second["last_assistant_message"], "Now the tests pass.");
    let both = Hooks {
        stop: vec![hook(), hook()],
        ..Hooks::default()
    };
    let (_, provider, _) = ran(
        vec![reply("Done.")],
        both,
        vec![exit(2, "", "go on"), exit(0, r#"{"continue":false}"#, "")],
    );
    assert_eq!(provider.requests().len(), 1, "the end wins");
}

#[test]
fn a_stop_hook_that_always_continues_ends_after_eight_turns_without_a_tool() {
    let hooks = Hooks {
        stop: vec![hook()],
        ..Hooks::default()
    };
    let replies = (0..10).map(|_| reply("Still nothing.")).collect();
    let exits = (0..10).map(|_| exit(2, "", "keep going")).collect();
    let (bodies, provider, _) = ran(replies, hooks, exits);
    assert_eq!(
        provider.requests().len(),
        9,
        "the first turn and eight more"
    );
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.message.contains("8 times in a row")
    )));
}

#[test]
fn a_failed_hook_changes_nothing_and_says_so() {
    let hooks = Hooks {
        pre_tool_use: vec![hook()],
        ..Hooks::default()
    };
    let call = serde_json::json!({ "command": "echo hi" }).to_string();
    let (bodies, _, _) = ran(
        vec![calls(&[("c1", "shell", &call)]), reply("Done.")],
        hooks,
        vec![exit(127, "", "not found")],
    );
    assert_eq!(outcomes(&bodies)[0].status, ToolStatus::Ok);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::HookRan(ran) if ran.result == HookResult::Failed { why: "exited 127".to_owned() }
    )));
}
