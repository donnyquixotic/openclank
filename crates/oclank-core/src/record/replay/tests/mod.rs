use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::provider::{ContentBlock, Disposition, Message, MessageRole, Protocol, RejectReason};
use crate::record::sim::SimFs;
use crate::record::*;
use crate::redact::Redactor;

mod captures;
mod ledger;
mod operations;
mod payloads;
mod traversal;

const OVER_INLINE: usize = MAX_INLINE_BYTES + 1;

/// A session under construction, written through the real writer.
struct Session {
    fs: SimFs,
    writer: Writer,
}

fn layout() -> Layout {
    Layout::new(PathBuf::from("/data/sessions/s"))
}

impl Session {
    fn new() -> Self {
        let fs = SimFs::new();
        fs.put_dir(Path::new("/data/sessions"));
        let writer = Writer::create(
            Arc::new(fs.clone()),
            Arc::new(Redactor::new()),
            layout(),
            NewSession {
                id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
                repository: "/work/proj".to_owned(),
                worktree: "/work/proj".to_owned(),
                git: None,
                branch: None,
                parent: None,
            },
        )
        .unwrap();
        Self { fs, writer }
    }

    fn append(&mut self, body: RecordBody) -> Seq {
        self.writer.append(body).unwrap().seq
    }

    fn input(&mut self, text: &str) -> Seq {
        self.input_with(text, Vec::new(), Vec::new())
    }

    fn input_with(
        &mut self,
        text: &str,
        attachments: Vec<Attachment>,
        images: Vec<InputImage>,
    ) -> Seq {
        self.append(RecordBody::UserInput(UserInput {
            text: text.to_owned(),
            attachments,
            images,
            source: InputSource::Tui,
            state: InputState::Immediate,
        }))
    }

    fn turn(&mut self, number: u32, inputs: Vec<Seq>) -> Seq {
        self.append(RecordBody::TurnStarted(TurnStarted {
            tools: None,
            turn: number,
            inputs,
            policy: Seq(1),
            bindings: Seq(1),
            depth: 0,
            context: ContextSummary {
                prefix_hash: hash(),
                estimated_tokens: 0,
            },
        }))
    }

    fn finish_turn(&mut self, number: u32) {
        self.append(RecordBody::TurnFinished(TurnFinished {
            turn: number,
            reason: TurnEnd::Completed,
            steps: 1,
            usage: Usage::default(),
            cost_usd: Cost::default(),
        }));
    }

    fn reserve(&mut self, purpose: Purpose) -> Seq {
        let op = self.writer.next_seq();
        self.append(RecordBody::RequestReserved(RequestReserved {
            op,
            attempt: 1,
            purpose,
            role: Role::Implementer,
            endpoint: "local".to_owned(),
            model: "m".to_owned(),
            reservation_usd: Money::ZERO,
            budget_remaining_usd: None,
            prefix_hash: hash(),
            output_limit: 10,
        }))
    }

    fn output(&mut self, op: Seq, content: Vec<StoredBlock>) -> Seq {
        self.append(RecordBody::ModelOutput(ModelOutput {
            op,
            attempt: 1,
            content,
            partial: false,
            truncated_output: false,
        }))
    }

    fn reply(&mut self, text: &str) -> Seq {
        let op = self.reserve(Purpose::Turn);
        self.output(op, vec![text_block(text)])
    }

    fn call(&mut self, id: &str, tool: &str, origin: Origin, display: &str) -> Seq {
        let op = self.writer.next_seq();
        self.append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: id.to_owned(),
            tool: tool.to_owned(),
            args_display: display.to_owned(),
            origin,
        }))
    }

    fn outcome(&mut self, op: Seq, status: ToolStatus, result: &str) {
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: Spill::Inline(result.to_owned()),
            capture: None,
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }));
    }

    fn replay(self) -> Replay {
        let Self { fs, mut writer } = self;
        writer.sync_pending().unwrap();
        drop(writer);
        replay_of(&fs)
    }
}

fn replay_of(fs: &SimFs) -> Replay {
    let opened = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap();
    let layout = layout();
    Replay::fold(&opened.records, &Payloads::new(fs, &layout)).unwrap()
}

fn hash() -> ContentHash {
    ContentHash::of(b"x")
}

fn text_block(text: &str) -> StoredBlock {
    StoredBlock::Text {
        text: Spill::Inline(text.to_owned()),
    }
}

fn object(value: Value) -> JsonObject {
    serde_json::from_value(value).unwrap()
}

fn tool_use(id: &str, args: Value) -> StoredBlock {
    StoredBlock::ToolUse {
        id: id.to_owned(),
        name: "shell".to_owned(),
        disposition: Disposition::Executable,
        args: Spill::Inline(object(args)),
        display: None,
    }
}

fn model_origin(output: Seq) -> Origin {
    Origin::Model { output, index: 0 }
}

fn text_of(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn texts(replay: &Replay) -> Vec<String> {
    replay.conversation.iter().map(text_of).collect()
}

fn roles(replay: &Replay) -> Vec<MessageRole> {
    replay.conversation.iter().map(|m| m.role).collect()
}

fn remove_payload(session: &Session, key: &str) {
    let key = PayloadKey::try_from(key.to_owned()).unwrap();
    session.fs.remove_for_test(&layout().payload(&key));
}

#[test]
fn inputs_and_replies_become_messages_in_order() {
    let mut session = Session::new();
    let input = session.input("fix it");
    session.turn(1, vec![input]);
    session.reply("done");
    session.finish_turn(1);
    let replay = session.replay();
    assert_eq!(roles(&replay), [MessageRole::User, MessageRole::Assistant]);
    assert_eq!(texts(&replay), ["fix it", "done"]);
    assert_eq!(replay.turn, 1);
    assert_eq!(replay.open_turn, None);
}

#[test]
fn an_input_listed_in_no_turn_is_queued_in_order() {
    let mut session = Session::new();
    let first = session.input("one");
    let second = session.input("two");
    let replay = session.replay();
    assert_eq!(replay.conversation, Vec::<Message>::new());
    assert_eq!(replay.queued_inputs, [first, second]);
}

#[test]
fn queued_inputs_become_separate_messages_at_their_turn() {
    let mut session = Session::new();
    let first = session.input("one");
    let second = session.input("two");
    session.turn(1, vec![first, second]);
    let replay = session.replay();
    assert_eq!(texts(&replay), ["one", "two"]);
    assert_eq!(replay.queued_inputs, Vec::<Seq>::new());
}

#[test]
fn an_input_listed_twice_is_delivered_once() {
    let mut session = Session::new();
    let input = session.input("once");
    session.turn(1, vec![input]);
    session.turn(2, vec![input]);
    assert_eq!(texts(&session.replay()), ["once"]);
}

#[test]
fn a_turn_without_its_finish_is_open() {
    let mut session = Session::new();
    let input = session.input("go");
    session.turn(1, vec![input]);
    assert_eq!(session.replay().open_turn, Some(1));
}

#[test]
fn compaction_and_title_outputs_never_appear_as_assistant_messages() {
    let mut session = Session::new();
    let input = session.input("go");
    session.turn(1, vec![input]);
    let title = session.reserve(Purpose::Title);
    session.output(title, vec![text_block("a title")]);
    let compaction = session.reserve(Purpose::Compaction);
    session.output(compaction, vec![text_block("a summary")]);
    assert_eq!(texts(&session.replay()), ["go"]);
}

#[test]
fn a_tool_outcome_answers_its_call() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let output = session.output(op, vec![tool_use("call_1", json!({"command": "ls"}))]);
    let call = session.call("call_1", "shell", model_origin(output), "ls");
    session.outcome(call, ToolStatus::Ok, "a.txt");
    let replay = session.replay();
    assert_eq!(roles(&replay), [MessageRole::Assistant, MessageRole::Tool]);
    assert_eq!(
        replay.conversation[1].content,
        [ContentBlock::ToolResult {
            tool_use_id: "call_1".to_owned(),
            text: "a.txt".to_owned(),
            is_error: false,
        }]
    );
}

#[test]
fn a_failed_tool_is_reported_as_an_error() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let output = session.output(op, vec![tool_use("call_1", json!({}))]);
    let call = session.call("call_1", "shell", model_origin(output), "ls");
    session.outcome(call, ToolStatus::Error, "no such file");
    let replay = session.replay();
    assert!(matches!(
        replay.conversation[1].content[0],
        ContentBlock::ToolResult { is_error: true, .. }
    ));
}

#[test]
fn a_users_command_becomes_a_user_message() {
    let mut session = Session::new();
    let call = session.call("", "user_shell", Origin::User, "ls -l");
    session.outcome(call, ToolStatus::Ok, "total 0");
    let replay = session.replay();
    assert_eq!(roles(&replay), [MessageRole::User]);
    assert_eq!(texts(&replay), ["[you ran: ls -l]|total 0"]);
}

#[test]
fn calls_sharing_an_id_keep_one_place_and_one_result() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let rejected = StoredBlock::ToolUse {
        id: "dup".to_owned(),
        name: "shell".to_owned(),
        disposition: Disposition::NotExecutable(RejectReason::Duplicate),
        args: Spill::Inline(JsonObject::new()),
        display: Some("{}".to_owned()),
    };
    let blocks = vec![rejected.clone(), rejected];
    let output = session.output(op, blocks);
    let first = session.call("dup", "shell", model_origin(output), "a");
    session.outcome(first, ToolStatus::NotExecuted, "duplicate call");
    let second = session.call("dup", "shell", model_origin(output), "b");
    session.outcome(second, ToolStatus::NotExecuted, "duplicate call");
    let replay = session.replay();
    assert_eq!(replay.conversation.len(), 2);
    assert_eq!(replay.conversation[0].content.len(), 1);
}

#[test]
fn every_tool_result_follows_its_tool_use() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let blocks = vec![tool_use("a", json!({})), tool_use("b", json!({}))];
    let output = session.output(op, blocks);
    for id in ["a", "b"] {
        let call = session.call(id, "shell", model_origin(output), "x");
        session.outcome(call, ToolStatus::Ok, "ok");
    }
    let mut seen = Vec::new();
    for message in session.replay().conversation {
        for block in message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => seen.push(id),
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    assert!(seen.contains(&tool_use_id), "{tool_use_id}");
                }
                _ => {}
            }
        }
    }
    assert_eq!(seen, ["a", "b"]);
}

#[test]
fn a_compaction_replaces_its_ranges_with_the_summary() {
    let mut session = Session::new();
    let first = session.input("old");
    session.turn(1, vec![first]);
    let reply = session.reply("old reply");
    let kept = session.input("new");
    session.turn(2, vec![kept]);
    let op = session.writer.next_seq();
    session.append(RecordBody::Compaction(Compaction {
        op,
        summary: Spill::Inline("we talked".to_owned()),
        omitted: vec![[first, reply]],
        paths_touched: Vec::new(),
        tokens_before: 100,
        tokens_after: 10,
    }));
    assert_eq!(
        texts(&session.replay()),
        ["[summary of the earlier conversation]\nwe talked", "new"]
    );
}

#[test]
fn the_latest_policy_and_bindings_win() {
    let policy = |mode| Policy {
        mode,
        lowered_from: None,
        rules: Vec::new(),
        deny_rules: Vec::new(),
        protected_paths: Vec::new(),
        secret_exclusions: None,
        sandbox: SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
        no_sandbox_flag: false,
        source: ConfigSource::Command,
        from_answer: None,
        declined: None,
    };
    let bindings = |style: &str| {
        let binding = Binding {
            endpoint: "local".to_owned(),
            model: "m".to_owned(),
            effort: None,
        };
        Bindings {
            planner: binding.clone(),
            implementer: binding.clone(),
            reviewer: binding.clone(),
            session_model: binding,
            budgets: Budgets {
                session_usd: None,
                task_usd: None,
            },
            style: style.to_owned(),
            source: ConfigSource::Command,
        }
    };
    let mut session = Session::new();
    session.append(RecordBody::Policy(policy(PermissionMode::Ask)));
    session.append(RecordBody::Bindings(bindings("normal")));
    let latest_policy = session.append(RecordBody::Policy(policy(PermissionMode::AutoEdit)));
    let latest_bindings = session.append(RecordBody::Bindings(bindings("minimal")));
    let replay = session.replay();
    let expected_policy = Some((latest_policy, policy(PermissionMode::AutoEdit)));
    assert_eq!(replay.policy, expected_policy);
    assert_eq!(
        replay.bindings,
        Some((latest_bindings, bindings("minimal")))
    );
}

#[test]
fn attachments_arrive_with_their_message() {
    let mut session = Session::new();
    let attachment = Attachment {
        path: "src/lib.rs".to_owned(),
        kind: AttachmentKind::File,
        body: AttachmentBody::Content("fn main() {}".to_owned()),
        hash: hash(),
    };
    let input = session.input_with("read this", vec![attachment], Vec::new());
    session.turn(1, vec![input]);
    assert_eq!(
        texts(&session.replay()),
        ["read this|[attached src/lib.rs]\nfn main() {}"]
    );
}

#[test]
fn replay_reads_the_same_across_a_rotation() {
    let mut session = Session::new();
    let first = session.input("one");
    session.turn(1, vec![first]);
    session.writer.rotate().unwrap();
    let second = session.input("two");
    session.turn(2, vec![second]);
    let replay = session.replay();
    assert_eq!(texts(&replay), ["one", "two"]);
    assert_eq!(replay.turn, 2);
}

#[test]
fn bindings_another_build_recorded_replay_whatever_names_they_hold() {
    // Names this build refuses as identifiers are history in a record: they
    // read and replay, and are refused only when put to use.
    let binding = Binding {
        endpoint: "Not An Endpoint".to_owned(),
        model: String::new(),
        effort: None,
    };
    let bindings = Bindings {
        planner: binding.clone(),
        implementer: binding.clone(),
        reviewer: binding.clone(),
        session_model: binding,
        budgets: Budgets {
            session_usd: None,
            task_usd: None,
        },
        style: "default".to_owned(),
        source: ConfigSource::Initial,
    };
    let mut session = Session::new();
    let seq = session.append(RecordBody::Bindings(bindings.clone()));
    assert_eq!(session.replay().bindings, Some((seq, bindings)));
}
