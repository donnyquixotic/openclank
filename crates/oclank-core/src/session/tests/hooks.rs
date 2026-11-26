//! Your hooks in a session: a refusal before a call, what a hook adds to a
//! result, and `Stop` sending the model back or ending the turn.

use std::collections::VecDeque;

use serde_json::Value;
use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Submission};
use crate::hooks::{DEFAULT_TIMEOUT, Hook, HookExit, HookRunner, Hooks};
use crate::record::{
    DenyReason, GoalStop, HookResult, InputSource, InputState, ToolOutcome, ToolStatus, TurnEnd,
};
use crate::workspace::Workspace;

/// Answers each hook run with the next of its exits, and keeps what each
/// was given, with the folder it ran in as `folder`; with `cancels`, the
/// turn is cancelled while a hook runs, as Esc does.
#[derive(Default)]
pub(super) struct Runner {
    exits: Mutex<VecDeque<HookExit>>,
    pub(super) inputs: Mutex<Vec<Value>>,
    cancels: bool,
}

impl HookRunner for Runner {
    fn run(
        &self,
        _command: &str,
        folder: &std::path::Path,
        input: &[u8],
        stop: &crate::tools::Stop,
    ) -> Result<HookExit, crate::hooks::HookError> {
        if self.cancels {
            stop.cancel().cancel();
        }
        let mut input: Value = serde_json::from_slice(input).unwrap();
        input["folder"] = folder.to_string_lossy().into();
        self.inputs.lock().unwrap().push(input);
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

pub(super) fn hook() -> Hook {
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
    let runner = Runner {
        exits: Mutex::new(exits.into()),
        ..Runner::default()
    };
    let message = Command::Submit(Submission {
        text: "Clean up.".to_owned(),
        source: InputSource::ExecArg,
    });
    run_from(message, FakeProvider::new(replies), hooks, runner)
}

/// Runs `provider` with `hooks` and `runner` from `first`, as `exec` would.
fn run_from(
    first: Command,
    provider: FakeProvider,
    hooks: Hooks,
    runner: Runner,
) -> (Vec<RecordBody>, Arc<FakeProvider>, Arc<Runner>) {
    let store = Store::new();
    let provider = Arc::new(provider);
    let runner = Arc::new(runner);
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
    sender.try_send(first).unwrap();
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
fn a_stop_hook_that_always_continues_ends_after_eight_turns_without_a_tool_in_all() {
    let hooks = Hooks {
        stop: vec![hook()],
        ..Hooks::default()
    };
    let replies = (0..10).map(|_| reply("Still nothing.")).collect();
    let exits = (0..10).map(|_| exit(2, "", "keep going")).collect();
    let (bodies, provider, _) = ran(replies, hooks, exits);
    assert_eq!(
        provider.requests().len(),
        8,
        "the first turn and seven more"
    );
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.message.contains("8 turns in a row")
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

fn hook_inputs(bodies: &[RecordBody]) -> Vec<&str> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::UserInput(input) if input.source == InputSource::Hook => {
                Some(input.text.as_str())
            }
            _ => None,
        })
        .collect()
}

fn stop_hooks() -> Hooks {
    Hooks {
        stop: vec![hook()],
        ..Hooks::default()
    }
}

#[test]
fn a_cancel_while_a_stop_hook_runs_ends_the_turn_and_drops_its_continuation() {
    let runner = Runner {
        exits: Mutex::new([exit(2, "", "go on")].into()),
        cancels: true,
        ..Runner::default()
    };
    let message = Command::Submit(Submission {
        text: "Clean up.".to_owned(),
        source: InputSource::ExecArg,
    });
    let (bodies, provider, _) = run_from(
        message,
        FakeProvider::new(vec![reply("Done."), reply("Again.")]),
        stop_hooks(),
        runner,
    );
    assert_eq!(hook_inputs(&bodies), Vec::<&str>::new());
    assert_eq!(provider.requests().len(), 1);
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::TurnFinished(finished) if finished.reason == TurnEnd::Cancelled
    )));
}

#[test]
fn with_a_goal_set_a_stop_hook_that_always_continues_pauses_it_and_the_judge_isnt_asked() {
    let runner = Runner {
        exits: Mutex::new((0..10).map(|_| exit(2, "", "keep going")).collect()),
        ..Runner::default()
    };
    let goal = Command::SetGoal(Submission {
        text: "ship it".to_owned(),
        source: InputSource::Tui,
    });
    let replies = (0..10).map(|_| reply("Still nothing.")).collect();
    let (bodies, provider, _) = run_from(goal, FakeProvider::new(replies), stop_hooks(), runner);
    assert_eq!(provider.requests().len(), 8, "no judge among them");
    assert!(
        bodies.iter().any(|body| matches!(
            body,
            RecordBody::Goal(crate::record::Goal::Stopped {
                why: GoalStop::NoProgress
            })
        )),
        "{bodies:?}"
    );
}

#[test]
fn a_long_reason_from_a_stop_hook_is_kept_whole_and_cut_to_each_requests_window() {
    let runner = Runner {
        exits: Mutex::new([exit(2, "", &"x".repeat(100_000)), exit(0, "", "")].into()),
        ..Runner::default()
    };
    let message = Command::Submit(Submission {
        text: "Clean up.".to_owned(),
        source: InputSource::ExecArg,
    });
    let provider =
        FakeProvider::new(vec![reply("Done."), reply("Again.")]).with_window(8_000, 1_000);
    let (bodies, provider, _) = run_from(message, provider, stop_hooks(), runner);
    // Bounded as a hook's output is, the record still holds more than this
    // model's request does, so a larger model would get more of it.
    let recorded = hook_inputs(&bodies)[0].len();
    let sent = &provider.requests()[1].messages;
    let ContentBlock::HookReason { text } = &sent.last().unwrap().content[0] else {
        panic!("{sent:?}");
    };
    // A quarter of 8,000 tokens, at three bytes each.
    assert!(text.len() <= 6_000, "{}", text.len());
    assert!(recorded > 6_000, "{recorded}");
    assert!(text.contains("cut here to fit the model's context window"));
}

#[test]
fn stop_hook_active_says_whether_a_stop_hook_started_this_turn_not_an_earlier_one() {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut session =
        Session::start(writer(&store), setup(provider, &PLAIN), Box::new(|_| {})).unwrap();
    let reason = session
        .record_input("go on".to_owned(), InputSource::Hook, InputState::Immediate)
        .unwrap();
    session.start_turn(1, vec![reason]).unwrap();
    assert!(session.turn_started_by_a_hook());
    let cancel = CancellationToken::new();
    let totals = Totals::default();
    session
        .finish_turn(1, &totals, TurnEnd::Completed, &cancel)
        .unwrap();
    // A turn an agent's report starts delivers no input of its own.
    session.start_turn(2, Vec::new()).unwrap();
    assert!(!session.turn_started_by_a_hook());
}

#[test]
fn a_cancel_while_a_pre_tool_use_hook_runs_stops_the_call_and_the_hooks_after_it() {
    let hooks = Hooks {
        pre_tool_use: vec![hook(), hook()],
        ..Hooks::default()
    };
    let runner = Runner {
        cancels: true,
        ..Runner::default()
    };
    let call = serde_json::json!({ "command": "echo hi", "background": true }).to_string();
    let message = Command::Submit(Submission {
        text: "Clean up.".to_owned(),
        source: InputSource::ExecArg,
    });
    let replies = FakeProvider::new(vec![calls(&[("c1", "shell", &call)]), reply("Done.")]);
    let (bodies, _, runner) = run_from(message, replies, hooks, runner);
    assert_eq!(
        runner.inputs.lock().unwrap().len(),
        1,
        "the second didn't run"
    );
    assert_ne!(outcomes(&bodies)[0].status, ToolStatus::Ok);
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::CommandStarted(_)))
    );
}

#[test]
fn a_goal_judged_between_stop_hook_turns_shares_their_count_of_eight() {
    // The hook sends the model back on every other turn, as one that reads
    // `stop_hook_active` would; the judge answers the turns between.
    let exits = (0..8).map(|turn| {
        if turn % 2 == 0 {
            exit(2, "", "go on")
        } else {
            exit(0, "", "")
        }
    });
    let runner = Runner {
        exits: Mutex::new(exits.collect()),
        ..Runner::default()
    };
    let goal = Command::SetGoal(Submission {
        text: "ship it".to_owned(),
        source: InputSource::Tui,
    });
    let mut replies = Vec::new();
    for turn in 1..=8 {
        replies.push(reply("Still nothing."));
        if turn % 2 == 0 && turn < 8 {
            replies.push(reply("not met: nothing has changed"));
        }
    }
    let (bodies, provider, _) = run_from(goal, FakeProvider::new(replies), stop_hooks(), runner);
    assert_eq!(
        provider.requests().len(),
        11,
        "eight turns and three judgements"
    );
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::Goal(crate::record::Goal::Stopped {
            why: GoalStop::NoProgress
        })
    )));
}
