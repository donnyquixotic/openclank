use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::provider::{ContentBlock, Disposition, MessageRole};
use crate::record::sim::{Fault, SimFs};
use crate::record::*;
use crate::redact::Redactor;

mod children;
mod details;
mod edits;
mod grants;
mod read_proof;
mod read_state;
mod reconcile;
mod sizes;
mod stop;
mod sweeps;
mod table;
mod upgrade;

const SESSION: &str = "019a6d0e-7c00-7000-8000-000000000001";

fn layout() -> Layout {
    Layout::new(PathBuf::from("/data/sessions/s"))
}

fn session_id() -> SessionId {
    serde_json::from_value(json!(SESSION)).unwrap()
}

const CHILD: &str = "019a6d0e-7c00-7000-8000-000000000002";

fn child_layout() -> Layout {
    Layout::new(PathBuf::from(format!("/data/sessions/{CHILD}")))
}

fn child_id() -> SessionId {
    serde_json::from_value(json!(CHILD)).unwrap()
}

fn hash() -> ContentHash {
    ContentHash::of(b"x")
}

fn money(text: &str) -> Money {
    text.parse().unwrap()
}

fn sandbox(available: bool) -> SandboxState {
    SandboxState {
        available,
        kind: if available {
            SandboxKind::Landlock
        } else {
            SandboxKind::None
        },
        reason: (!available).then(|| "no landlock".to_owned()),
    }
}

/// Finds every path at the intended result [`Builder::edit`] records.
struct Found;

impl Inspector for Found {
    fn inspect(&self, _worktree: &str, _: &str) -> Inspected {
        Inspected::File {
            hash: ContentHash::of(b"after"),
            mode: Mode::Regular,
        }
    }
}

/// A rules file in memory that stores, declines or fails as a test sets.
#[derive(Default)]
struct Rules {
    stored: Mutex<Vec<Rule>>,
    calls: Mutex<usize>,
    decline: Option<GrantDecline>,
    fail: bool,
}

impl Grants for Rules {
    fn store(&self, rule: &Rule) -> io::Result<Stored> {
        *self.calls.lock().unwrap() += 1;
        if self.fail {
            return Err(io::Error::other("the rules directory did not sync"));
        }
        if let Some(reason) = self.decline {
            return Ok(Stored::Declined(reason));
        }
        let mut stored = self.stored.lock().unwrap();
        if !stored.contains(rule) {
            stored.push(rule.clone());
        }
        Ok(Stored::Stored)
    }
}

/// Finds more than a record holds inline, so its settlement spills.
struct FoundAtLength;

impl Inspector for FoundAtLength {
    fn inspect(&self, _worktree: &str, _: &str) -> Inspected {
        Inspected::Unavailable("y".repeat(MAX_INLINE_BYTES))
    }
}

/// A session a crash cut, written through the real writer.
struct Builder {
    fs: SimFs,
    writer: Writer,
}

impl Builder {
    fn new(mode: PermissionMode) -> Self {
        let fs = SimFs::new();
        fs.put_dir(Path::new("/data/sessions"));
        Self::create(fs, layout(), session_id(), None, mode)
    }

    /// The child the delegate `op` of this session spawned.
    fn child(&self, op: Seq) -> Self {
        let parent = ParentRef {
            session: session_id(),
            op,
        };
        let mode = PermissionMode::Ask;
        Self::create(
            self.fs.clone(),
            child_layout(),
            child_id(),
            Some(parent),
            mode,
        )
    }

    fn create(
        fs: SimFs,
        layout: Layout,
        id: SessionId,
        parent: Option<ParentRef>,
        mode: PermissionMode,
    ) -> Self {
        let source = if parent.is_some() {
            ConfigSource::Parent
        } else {
            ConfigSource::Initial
        };
        let writer = Writer::create(
            Arc::new(fs.clone()),
            Arc::new(Redactor::new()),
            layout,
            NewSession {
                id,
                repository: "/work/proj".to_owned(),
                worktree: "/work/proj".to_owned(),
                git: None,
                branch: None,
                parent,
            },
        )
        .unwrap();
        let mut builder = Self { fs, writer };
        builder.append(RecordBody::Policy(Policy {
            mode,
            lowered_from: None,
            rules: Vec::new(),
            deny_rules: Vec::new(),
            protected_paths: vec![".env".to_owned()],
            secret_exclusions: None,
            sandbox: sandbox(true),
            no_sandbox_flag: true,
            source,
            from_answer: None,
            declined: None,
        }));
        builder
    }

    fn append(&mut self, body: RecordBody) -> Seq {
        self.writer.append(body).unwrap().seq
    }

    fn turn(&mut self, number: u32) -> Seq {
        let input = self.input("go", InputState::Immediate);
        self.append(RecordBody::TurnStarted(TurnStarted {
            tools: None,
            turn: number,
            inputs: vec![input],
            policy: Seq(2),
            bindings: Seq(2),
            depth: 0,
            context: ContextSummary {
                prefix_hash: hash(),
                estimated_tokens: 0,
            },
        }))
    }

    fn input(&mut self, text: &str, state: InputState) -> Seq {
        self.append(RecordBody::UserInput(UserInput {
            text: text.to_owned(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Tui,
            state,
        }))
    }

    fn reserve(&mut self, purpose: Purpose, reservation: &str) -> Seq {
        let op = self.writer.next_seq();
        self.reserve_attempt(op, 1, purpose, reservation);
        op
    }

    fn reserve_attempt(&mut self, op: Seq, attempt: u32, purpose: Purpose, reservation: &str) {
        self.append(RecordBody::RequestReserved(RequestReserved {
            op,
            attempt,
            purpose,
            role: Role::Implementer,
            endpoint: "local".to_owned(),
            model: "m".to_owned(),
            reservation_usd: money(reservation),
            budget_remaining_usd: None,
            prefix_hash: hash(),
            output_limit: 10,
        }));
    }

    fn settle_request(&mut self, op: Seq, attempt: u32, charged: &str) {
        self.append(RecordBody::RequestOutcome(RequestOutcome {
            op,
            attempt,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage {
                input: 5,
                output: 2,
                cache_read: 0,
                cache_write: 0,
                reported: true,
            },
            accounting: Accounting::Settled,
            cost_usd: Cost {
                charged: money(charged),
                uncertain: Money::ZERO,
            },
            stop_reason: Some(StopReason::ToolUse),
        }));
    }

    /// A model output with one executable tool use per id.
    fn tool_uses(&mut self, op: Seq, ids: &[&str]) -> Seq {
        let content = ids
            .iter()
            .map(|id| StoredBlock::ToolUse {
                id: (*id).to_owned(),
                name: "shell".to_owned(),
                disposition: Disposition::Executable,
                args: Spill::Inline(serde_json::from_value(json!({"cmd": id})).unwrap()),
                display: None,
            })
            .collect();
        self.append(RecordBody::ModelOutput(ModelOutput {
            op,
            attempt: 1,
            content,
            partial: false,
            truncated_output: false,
        }))
    }

    fn call(&mut self, output: Seq, index: u32, id: &str, tool: &str) -> Seq {
        let op = self.writer.next_seq();
        self.append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: id.to_owned(),
            tool: tool.to_owned(),
            args_display: id.to_owned(),
            origin: Origin::Model { output, index },
        }))
    }

    fn decide(&mut self, op: Seq, decision: Decision, deny_reason: Option<PolicyDenial>) {
        self.append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision,
            rule: Some(None),
            reason: "because".to_owned(),
            deny_reason: Some(deny_reason),
            policy: Seq(2),
            live_policy: SessionSeq {
                session: session_id(),
                seq: Seq(2),
            },
        }));
    }

    fn prompt(&mut self, op: Seq) {
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash(),
            display: "run?".to_owned(),
            for_session: None,
        }));
    }

    fn answer(&mut self, op: Seq, answer: Answer) -> Seq {
        self.answer_with(op, answer, None)
    }

    fn answer_with(&mut self, op: Seq, answer: Answer, rule: Option<Rule>) -> Seq {
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash(),
            answer,
            rule,
        }))
    }

    fn intent(&mut self, op: Seq, tool: &str, sandbox: AppliedSandbox) {
        self.append(RecordBody::ToolIntent(ToolIntent {
            after: None,
            read_execution: None,
            op,
            tool: tool.to_owned(),
            args: Spill::Inline(JsonObject::new()),
            intent_hash: hash(),
            cwd: "/work/proj".to_owned(),
            preimage: Some(None),
            observed_absent: Vec::new(),
            sandbox,
            env_policy: hash(),
            timeout_ms: 10,
            policy: Seq(2),
            child: Some(None),
            child_budget_usd: Some(None),
        }));
    }

    /// The intent of an edit of `path`, read as a regular file.
    fn edit(&mut self, op: Seq, path: &str) {
        self.append(RecordBody::ToolIntent(ToolIntent {
            after: Some(AfterImage {
                hash: ContentHash::of(b"after"),
                mode: Some(Mode::Regular),
            }),
            read_execution: None,
            op,
            tool: "edit".to_owned(),
            args: Spill::Inline(JsonObject::new()),
            intent_hash: hash(),
            cwd: "/work/proj".to_owned(),
            preimage: Some(Some(Preimage {
                path: path.to_owned(),
                hash: ContentHash::of(b"before"),
                mode: Some(Mode::Regular),
            })),
            observed_absent: Vec::new(),
            sandbox: unsandboxed(),
            env_policy: ContentHash::of(b"{}"),
            timeout_ms: 30_000,
            policy: Seq(2),
            child: Some(None),
            child_budget_usd: Some(None),
        }));
    }

    fn process(&mut self, op: Seq) {
        self.append(RecordBody::ProcessStarted(ProcessStarted {
            op,
            supervisor: ProcessIdentity {
                pid: 40,
                start_time: 7,
                boot_id: "boot".to_owned(),
            },
            pgid: 41,
        }));
    }

    fn reconcile(&mut self, op: Seq, note: &str) {
        self.append(RecordBody::Reconciled(Reconciled {
            op,
            verdict: Some(Verdict::Failed),
            note: note.to_owned(),
            ownership: OwnershipSettled::Resolved,
            stop: None,
        }));
    }

    fn outcome(&mut self, op: Seq, ownership: Option<Ownership>) {
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: Some(Exit::Code(0)),
            duration_ms: 3,
            result: Spill::Inline("ok".to_owned()),
            capture: None,
            touched: None,
            process: ownership.map(|ownership| ProcessOutcome {
                pgid: Some(41),
                reaped: true,
                ownership,
            }),
            edit: None,
            envelope: None,
        }));
    }

    fn undo(&mut self) -> Seq {
        let op = self.writer.next_seq();
        self.append(RecordBody::UndoIntent(UndoIntent {
            op,
            checkpoint: Seq(2),
            paths: Vec::new(),
        }))
    }

    fn compaction(&mut self) -> Seq {
        let op = self.writer.next_seq();
        self.append(RecordBody::CompactionStarted(CompactionStarted {
            op,
            turn: 1,
            trigger: CompactionTrigger::Threshold,
            episode: op,
            attempt: 1,
            request_op: Seq(op.0 + 1),
        }))
    }

    /// What a crash leaves: every record written so far.
    fn crash(mut self) -> SimFs {
        self.writer.sync_pending().unwrap();
        self.fs
    }
}

fn sandboxed(network: bool) -> AppliedSandbox {
    AppliedSandbox {
        applied: SandboxKind::Landlock,
        network,
        signals_scoped: Some(true),
    }
}

/// Landlock below ABI 6, which cannot keep signals inside the command tree.
fn unscoped() -> AppliedSandbox {
    AppliedSandbox {
        signals_scoped: Some(false),
        ..sandboxed(false)
    }
}

fn unsandboxed() -> AppliedSandbox {
    AppliedSandbox {
        applied: SandboxKind::None,
        network: false,
        signals_scoped: Some(false),
    }
}

fn try_resume(fs: &SimFs) -> Result<ResumedSession, ResumeError> {
    try_resume_with(fs, &Found)
}

fn try_resume_with(fs: &SimFs, inspector: &dyn Inspector) -> Result<ResumedSession, ResumeError> {
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let rules = Rules::default();
    resume(
        &effects,
        &Arc::new(Redactor::new()),
        &layout(),
        inspector,
        &rules,
    )
}

fn resume_fs(fs: &SimFs) -> ResumedSession {
    try_resume(fs).unwrap()
}

/// Every record on disk, read by a fresh opener.
fn records_of(fs: &SimFs) -> Vec<Record> {
    open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout())
        .unwrap()
        .records
}

/// What one resume wrote: every record after `from`.
fn written_after(fs: &SimFs, from: Seq) -> Vec<RecordBody> {
    records_of(fs)
        .into_iter()
        .filter(|record| record.seq > from)
        .map(|record| record.body)
        .collect()
}

fn last_seq(fs: &SimFs) -> Seq {
    records_of(fs).last().unwrap().seq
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

/// Every tool use in the conversation has exactly one result after it.
fn every_tool_use_is_answered(replay: &Replay) {
    let mut uses = Vec::new();
    let mut results = Vec::new();
    for message in &replay.conversation {
        for block in &message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => uses.push(id.clone()),
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    assert!(uses.contains(tool_use_id), "a result before its use");
                    assert_eq!(message.role, MessageRole::Tool);
                    results.push(tool_use_id.clone());
                }
                _ => {}
            }
        }
    }
    uses.sort();
    results.sort();
    assert_eq!(uses, results);
}
