//! Resuming a session that ended mid-turn: what it left open is closed,
//! nothing runs again, the model is told, and the conversation goes on.

use super::*;
use crate::provider::Disposition;
use crate::record::{
    ApprovalRequested, Header, InputState, JsonObject, ModelOutput, ModelSet, SCHEMA, ToolCall,
    ToolIntent, ToolOutcome, ToolStatus, TurnStarted, UserInput,
};

fn input(text: &str, state: InputState) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        source: InputSource::Tui,
        state,
    })
}

fn shell_use(id: &str) -> ContentBlock {
    tool_use("shell", id)
}

fn tool_use(tool: &str, id: &str) -> ContentBlock {
    let mut args = JsonObject::new();
    args.insert("command".to_owned(), json!("make deploy"));
    ContentBlock::ToolUse {
        id: id.to_owned(),
        name: tool.to_owned(),
        disposition: Disposition::Executable,
        args,
        display: None,
    }
}

/// A session that ended during its first turn: the model asked for the
/// shell calls `ids`, then `after` was written, and nothing more.
fn crashed(store: &Store, ids: &[&str], after: Vec<RecordBody>) {
    crashed_calling(store, "shell", ids, after);
}

/// As [`crashed`], the calls naming `tool`.
fn crashed_calling(store: &Store, tool: &str, ids: &[&str], after: Vec<RecordBody>) {
    let mut writer = writer(store);
    let mut append = |body| writer.append(body).unwrap().record.seq;
    append(RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: "/work/proj".to_owned(),
        model: binding("fake"),
        openclank: "0.0.0".to_owned(),
        forked: None,
    }));
    let first = append(input("Deploy it.", InputState::Immediate));
    append(RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs: vec![first],
        mode: PermissionMode::Ask,
        model: binding("fake"),
    }));
    append(RecordBody::ModelOutput(ModelOutput {
        op: Seq(4),
        attempt: 1,
        content: ids.iter().map(|id| tool_use(tool, id)).collect(),
        partial: false,
        truncated_output: false,
    }));
    for body in after {
        append(body);
    }
}

fn call(op: u64, id: &str) -> RecordBody {
    RecordBody::ToolCall(ToolCall {
        op: Seq(op),
        call_id: id.to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })
}

fn intent(op: u64) -> RecordBody {
    let mut args = JsonObject::new();
    args.insert("command".to_owned(), json!("make deploy"));
    RecordBody::ToolIntent(ToolIntent {
        op: Seq(op),
        tool: "shell".to_owned(),
        args,
        sandbox: None,
    })
}

/// The session in `store` resumed on a model that answers with
/// `responses`, with what it emitted.
pub(super) fn resume(store: &Store, responses: Vec<Vec<Scripted>>) -> Harness {
    let id = store
        .session_dir()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(responses));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let waits = Arc::new(Waits::default());
    let session = Session::resume(
        opened,
        setup_with(Arc::clone(&provider), &PLAIN, Arc::clone(&waits)),
        Box::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    Harness {
        store: store.clone(),
        provider,
        events,
        waits,
        session,
    }
}

fn outcomes(h: &Harness) -> Vec<ToolOutcome> {
    h.bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn a_call_cut_after_its_intent_is_interrupted_and_the_model_is_told() {
    let store = Store::new();
    crashed(&store, &["c1"], vec![call(5, "c1"), intent(5)]);
    let mut h = resume(&store, vec![reply("I will check the deploy first.")]);
    let [outcome] = &outcomes(&h)[..] else {
        panic!("expected one outcome");
    };
    assert_eq!(
        (outcome.op, outcome.status),
        (Seq(5), ToolStatus::Interrupted)
    );
    assert!(outcome.result.contains("may have completed"));
    let bodies = h.bodies();
    let resumed = bodies
        .iter()
        .position(|body| matches!(body, RecordBody::Resumed))
        .unwrap();
    assert!(matches!(
        &bodies[resumed + 2],
        RecordBody::TurnFinished(finished)
            if finished.turn == 1 && finished.reason == TurnEnd::Interrupted
    ));
    assert_eq!(h.say("Go on.").reason, TurnEnd::Completed);
    let sent = &h.provider.requests()[0].messages;
    assert_eq!(sent[0], text(MessageRole::User, "Deploy it."));
    assert_eq!(sent[1].content, [shell_use("c1")]);
    assert_eq!(
        sent[2].content,
        [ContentBlock::ToolResult {
            tool_use_id: "c1".to_owned(),
            text: outcome.result.clone(),
            is_error: true,
        }]
    );
    assert_eq!(sent[3], text(MessageRole::User, "Go on."));
    let turns: Vec<u32> = h
        .bodies()
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::TurnStarted(started) => Some(started.turn),
            _ => None,
        })
        .collect();
    assert_eq!(turns, [1, 2]);
}

#[test]
fn a_delegation_cut_after_its_intent_may_have_changed_files_and_does_not_run_again() {
    let store = Store::new();
    crashed_calling(&store, "delegate", &["d1"], vec![call(5, "d1"), intent(5)]);
    let h = resume(&store, Vec::new());
    let [outcome] = &outcomes(&h)[..] else {
        panic!("expected one outcome");
    };
    assert_eq!(outcome.status, ToolStatus::Interrupted);
    assert!(
        outcome
            .result
            .contains("may have completed and changed files"),
        "{}",
        outcome.result
    );
    assert_eq!(h.provider.requests().len(), 0, "nothing reruns");
}

#[test]
fn calls_that_never_reached_their_intent_are_answered_as_not_run() {
    let store = Store::new();
    // The first call waited on its prompt; the second never reached the
    // engine at all.
    let asked = RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ make deploy".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    });
    crashed(&store, &["c1", "c2"], vec![call(5, "c1"), asked]);
    let h = resume(&store, Vec::new());
    let outcomes = outcomes(&h);
    let statuses: Vec<ToolStatus> = outcomes.iter().map(|outcome| outcome.status).collect();
    assert_eq!(statuses, [ToolStatus::NotExecuted; 2]);
    assert_eq!(outcomes[0].op, Seq(5));
    let opened = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::ToolCall(call) if call.call_id == "c2" => Some(call),
        _ => None,
    });
    assert_eq!(opened.unwrap().op, outcomes[1].op);
    assert_eq!(h.conversation().open_calls, []);
}

#[test]
fn input_queued_before_the_end_is_given_back_unsent() {
    let store = Store::new();
    crashed(
        &store,
        &[],
        vec![
            input("Also update the changelog.", InputState::Queued),
            input("And bump the version.", InputState::Queued),
        ],
    );
    let h = resume(&store, Vec::new());
    assert_eq!(h.conversation().queued, []);
    let returned = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::InputReturned(returned) => Some(returned),
        _ => None,
    });
    let returned = returned.unwrap();
    assert_eq!(returned.inputs, [Seq(5), Seq(6)]);
    assert_eq!(
        returned.text,
        "Also update the changelog.\nAnd bump the version."
    );
    // Opened again, nothing is given back twice.
    drop(h);
    let h = resume(&store, Vec::new());
    let given: usize = h
        .bodies()
        .iter()
        .filter(|body| matches!(body, RecordBody::InputReturned(_)))
        .count();
    assert_eq!(given, 1);
}

#[test]
fn unstarted_commands_come_back_after_messages_so_no_draft_runs_a_message() {
    let store = Store::new();
    crashed(
        &store,
        &[],
        vec![
            input("!cargo test", InputState::Queued),
            RecordBody::CommandRan(crate::record::CommandRan {
                input: Seq(5),
                exit: Some(crate::record::Exit::Code(0)),
                text: "Exit code 0. No output.".to_owned(),
            }),
            input("!git status", InputState::Queued),
            input("explain this:\ngit clean -fd", InputState::Queued),
        ],
    );
    let h = resume(&store, Vec::new());
    let returned = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::InputReturned(returned) => Some(returned),
        _ => None,
    });
    let returned = returned.unwrap();
    assert_eq!(returned.inputs, [Seq(8), Seq(7)]);
    assert_eq!(returned.text, "explain this:\ngit clean -fd\n!git status");
    let left = h.conversation();
    assert_eq!(left.ran, [Seq(5)]);
    assert!(left.commands.is_empty() && !left.message_waiting);
}

#[test]
fn a_command_the_session_ended_during_may_have_completed_and_never_runs_again() {
    let store = Store::new();
    crashed(
        &store,
        &[],
        vec![
            input("!cargo publish", InputState::Queued),
            RecordBody::CommandStarted(crate::record::CommandStarted { input: Seq(5) }),
        ],
    );
    let h = resume(&store, Vec::new());
    let closed = h.bodies().into_iter().find_map(|body| match body {
        RecordBody::CommandRan(ran) => Some(ran),
        _ => None,
    });
    let closed = closed.unwrap();
    assert_eq!((closed.input, closed.exit), (Seq(5), None));
    assert!(
        closed.text.contains("may have completed"),
        "{}",
        closed.text
    );
    assert!(
        !h.bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::InputReturned(_)))
    );
    let left = h.conversation();
    assert_eq!(
        (left.ran.as_slice(), left.commands.len()),
        ([Seq(5)].as_slice(), 0)
    );
}

#[test]
fn a_prompt_sent_before_the_session_runs_goes_alone() {
    let store = Store::new();
    crashed(&store, &[], vec![input("Then deploy.", InputState::Queued)]);
    let h = resume(&store, vec![reply("Not deploying.")]);
    let (sender, commands) = tokio::sync::mpsc::channel(4);
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "Do not deploy.".to_owned(),
            source: InputSource::ExecArg,
        }))
        .unwrap();
    drop(sender);
    block_on(
        h.session
            .run(commands, Ending::Exec, CancellationToken::new()),
    )
    .unwrap();
    let sent = &h.provider.requests()[0].messages;
    assert_eq!(
        sent.last(),
        Some(&text(MessageRole::User, "Do not deploy."))
    );
    assert!(!sent.contains(&text(MessageRole::User, "Then deploy.")));
}

#[test]
fn a_session_left_in_auto_resumes_in_the_mode_its_start_names() {
    let store = Store::new();
    crashed(
        &store,
        &[],
        vec![RecordBody::Mode(ModeSet {
            mode: PermissionMode::Auto,
        })],
    );
    let h = resume(&store, Vec::new());
    let last = h.bodies().into_iter().rev().find_map(|body| match body {
        RecordBody::Mode(set) => Some(set.mode),
        _ => None,
    });
    assert_eq!(last, Some(PermissionMode::Ask));
}

#[test]
fn a_resumed_session_runs_in_the_current_mode_and_records_a_changed_model() {
    let store = Store::new();
    crashed(&store, &[], Vec::new());
    let h = resume(&store, Vec::new());
    let tail: Vec<RecordBody> = h.bodies().into_iter().rev().take(2).collect();
    // The recorded model is the current one, so only the mode is set.
    assert!(matches!(
        &tail[0],
        RecordBody::Mode(set) if set.mode == PermissionMode::Ask
    ));
    let store = Store::new();
    {
        let mut used = writer(&store);
        used.append(RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: "/work/proj".to_owned(),
            model: Binding {
                model: "vendor/retired".to_owned(),
                ..binding("fake")
            },
            openclank: "0.0.0".to_owned(),
            forked: None,
        }))
        .unwrap();
    }
    let h = resume(&store, Vec::new());
    assert_eq!(
        h.bodies().last(),
        Some(&RecordBody::Model(ModelSet {
            model: binding("fake")
        }))
    );
}

#[test]
fn an_image_from_before_goes_to_a_model_that_takes_none_as_a_note() {
    let store = Store::new();
    {
        let mut writer = writer(&store);
        let mut append = |body| writer.append(body).unwrap().record.seq;
        append(RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: "/work/proj".to_owned(),
            model: binding("fake"),
            openclank: "0.0.0".to_owned(),
            forked: None,
        }));
        let first = append(input("What is in shot.png?", InputState::Immediate));
        append(RecordBody::TurnStarted(TurnStarted {
            turn: 1,
            inputs: vec![first],
            mode: PermissionMode::Ask,
            model: binding("fake"),
        }));
        append(RecordBody::ImageAttached(crate::record::ImageAttached {
            input: first,
            path: "shot.png".to_owned(),
            kind: crate::provider::ImageKind::Png,
            data: "iVBORw0K".to_owned(),
        }));
    }
    let mut h = resume(&store, vec![reply("A chart.")]);
    h.say("And now?");
    let request = &h.provider.requests()[0];
    let blocks: Vec<&ContentBlock> = request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .collect();
    assert!(
        !blocks
            .iter()
            .any(|block| matches!(block, ContentBlock::Image { .. }))
    );
    assert!(blocks.iter().any(|block| matches!(
        block,
        ContentBlock::Text { text } if text.contains("this model takes no images")
    )));
}

#[test]
fn an_older_builds_agent_cut_with_its_call_names_the_commands_it_left_running() {
    use crate::record::Delegated;
    let store = Store::new();
    // The agent's own session, with a background command it started.
    let mut child = writer(&store);
    let child_id = child.session();
    child
        .append(RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: "/work/proj".to_owned(),
            model: binding("fake"),
            openclank: "0.0.0".to_owned(),
            forked: None,
        }))
        .unwrap();
    let mut args = JsonObject::new();
    args.insert("command".to_owned(), json!("npm run dev"));
    args.insert("background".to_owned(), json!(true));
    child
        .append(RecordBody::ToolIntent(ToolIntent {
            op: Seq(2),
            tool: "shell".to_owned(),
            args,
            sandbox: None,
        }))
        .unwrap();
    drop(child);
    // The session, cut while its call waited on the agent, as an older
    // build ran one.
    let mut parent = writer(&store);
    let id = parent.session();
    let mut append = |body| parent.append(body).unwrap();
    append(RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: "/work/proj".to_owned(),
        model: binding("fake"),
        openclank: "0.0.0".to_owned(),
        forked: None,
    }));
    append(input("Serve it.", InputState::Immediate));
    append(RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs: vec![Seq(2)],
        mode: PermissionMode::Ask,
        model: binding("fake"),
    }));
    append(RecordBody::ModelOutput(ModelOutput {
        op: Seq(4),
        attempt: 1,
        content: vec![tool_use("delegate", "d1")],
        partial: false,
        truncated_output: false,
    }));
    append(call(5, "d1"));
    append(intent(5));
    append(RecordBody::Delegated(Delegated {
        op: Seq(5),
        child: child_id,
        agent: "worker".to_owned(),
        label: None,
        checkout: None,
    }));
    drop(parent);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    Session::resume(opened, setup(provider, &PLAIN), Box::new(|_| {})).unwrap();
    let outcome = crate::record::read(&store.0, id)
        .unwrap()
        .into_iter()
        .find_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome),
            _ => None,
        })
        .unwrap();
    assert_eq!(outcome.status, ToolStatus::Interrupted);
    assert!(
        outcome
            .result
            .contains("may have completed and changed files")
            && outcome
                .result
                .contains("may still be running: command-2 `npm run dev`"),
        "{}",
        outcome.result
    );
}
