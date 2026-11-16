//! One sample of every record type, the stream the format tests pin.

use serde_json::{Value, json};

use crate::provider::{Disposition, Protocol, RejectReason};
use crate::record::*;

pub(super) fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn hash(digit: char) -> ContentHash {
    ContentHash::try_from(digit.to_string().repeat(64)).unwrap()
}

fn session() -> SessionId {
    from_json(json!("019a6d0e-7c00-7000-8000-000000000001"))
}

fn payload(key: &str) -> PayloadRef {
    PayloadRef {
        payload: PayloadKey::try_from(key.to_owned()).unwrap(),
        bytes: 70_000,
        hash: hash('c'),
    }
}

pub(super) fn money(text: &str) -> Money {
    text.parse().unwrap()
}

fn sandbox_off() -> SandboxState {
    SandboxState {
        available: false,
        kind: SandboxKind::None,
        reason: Some("kernel below the floor".to_owned()),
    }
}

fn binding() -> Binding {
    Binding {
        endpoint: "openrouter".to_owned(),
        model: "vendor/model".to_owned(),
        effort: Some(Effort::High),
    }
}

pub(super) fn header(seq: u64, segment: u32) -> Record {
    Record {
        seq: Seq(seq),
        at: "2026-11-03T09:00:00.000Z".to_owned(),
        body: RecordBody::Header(Header {
            schema: SCHEMA,
            session: session(),
            segment,
            previous: (segment > 1).then(|| "records-000001.jsonl".to_owned()),
            first_seq: Seq(seq),
            created_at: "2026-11-03T09:00:00.000Z".to_owned(),
            oclank: "0.1.0".to_owned(),
            repository: "/work/proj".to_owned(),
            worktree: "/work/proj".to_owned(),
            git: None,
            branch: None,
            parent: None,
            title: None,
        }),
        redacted: false,
    }
}

fn session_bodies() -> Vec<RecordBody> {
    vec![
        RecordBody::SegmentClosed(SegmentClosed {
            next: "records-000002.jsonl".to_owned(),
            next_header: Box::new(header(9, 2)),
        }),
        RecordBody::Repair(Repair {
            dropped_bytes: 12,
            dropped_prefix: "{\"seq\":7".to_owned(),
        }),
        RecordBody::Resumed(Resumed {
            from_seq: Seq(8),
            repaired: true,
            reconcile: vec![ReconcileEntry {
                session: session(),
                op: Some(Seq(5)),
                kind: ReconcileKind::UncertainEffect,
            }],
            queued_inputs: vec![Seq(6)],
            payloads_missing: vec!["5-args".to_owned()],
            omitted: Some(Omitted {
                payloads_missing: 2,
                ..Omitted::default()
            }),
        }),
        RecordBody::Shutdown(Shutdown {
            reason: ShutdownReason::ExecDone,
        }),
        RecordBody::Error(EngineError {
            class: "provider".to_owned(),
            message: "the endpoint refused".to_owned(),
            op: None,
        }),
        RecordBody::Title(Title {
            text: "Fix the parser".to_owned(),
        }),
        RecordBody::Policy(Policy {
            mode: PermissionMode::AutoEdit,
            lowered_from: None,
            rules: vec![Rule(from_json(json!({"executable": "/usr/bin/cargo"})))],
            deny_rules: Vec::new(),
            protected_paths: vec![".git/**".to_owned()],
            secret_exclusions: None,
            sandbox: sandbox_off(),
            no_sandbox_flag: false,
            source: ConfigSource::AlwaysAnswer,
            from_answer: Some(SessionSeq {
                session: session(),
                seq: Seq(4),
            }),
            declined: None,
        }),
        RecordBody::Bindings(Bindings {
            planner: binding(),
            implementer: binding(),
            reviewer: binding(),
            session_model: binding(),
            budgets: Budgets {
                session_usd: Some(money("5.00")),
                task_usd: None,
            },
            style: "normal".to_owned(),
            source: ConfigSource::Initial,
        }),
        RecordBody::TurnStarted(TurnStarted {
            tools: None,
            turn: 1,
            inputs: vec![Seq(2)],
            policy: Seq(3),
            bindings: Seq(4),
            depth: 0,
            context: ContextSummary {
                prefix_hash: hash('a'),
                estimated_tokens: 1200,
            },
        }),
        RecordBody::TurnFinished(TurnFinished {
            turn: 1,
            reason: TurnEnd::Completed,
            steps: 2,
            usage: Usage {
                input: 10,
                output: 20,
                cache_read: 30,
                cache_write: 40,
                reported: true,
            },
            cost_usd: Cost {
                charged: money("0.000000123"),
                uncertain: Money::ZERO,
            },
        }),
        RecordBody::UserInput(UserInput {
            text: "fix it".to_owned(),
            attachments: vec![
                Attachment {
                    path: "src/lib.rs".to_owned(),
                    kind: AttachmentKind::File,
                    body: AttachmentBody::Content("fn main() {}".to_owned()),
                    hash: hash('a'),
                },
                Attachment {
                    path: "big.log".to_owned(),
                    kind: AttachmentKind::File,
                    body: AttachmentBody::Payload(payload("2-attachment-1")),
                    hash: hash('b'),
                },
            ],
            images: vec![InputImage {
                path: "shot.png".to_owned(),
                media_type: "image/png".to_owned(),
                payload: payload("2-image-0"),
                hash: hash('c'),
            }],
            source: InputSource::Tui,
            state: InputState::Queued,
        }),
        RecordBody::Command(Command {
            name: "compact".to_owned(),
            args: String::new(),
            source: InputSource::Tui,
        }),
    ]
}

fn request_bodies() -> Vec<RecordBody> {
    vec![
        RecordBody::RequestReserved(RequestReserved {
            op: Seq(5),
            attempt: 1,
            purpose: Purpose::Turn,
            role: Role::Implementer,
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
            reservation_usd: money("0.25"),
            budget_remaining_usd: None,
            prefix_hash: hash('a'),
            output_limit: 4096,
        }),
        RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(5),
            attempt: 1,
            status: RequestStatus::Error,
            error: Some(ErrorInfo {
                class: ErrorClass::Retryable,
                message: "503".to_owned(),
            }),
            usage: Usage::default(),
            accounting: Accounting::Uncertain,
            cost_usd: Cost {
                charged: Money::ZERO,
                uncertain: money("0.25"),
            },
            stop_reason: Some(StopReason::ToolUse),
        }),
        RecordBody::ModelOutput(ModelOutput {
            op: Seq(5),
            attempt: 1,
            content: vec![
                StoredBlock::Text {
                    text: Spill::Inline("Looking.".to_owned()),
                },
                StoredBlock::Text {
                    text: Spill::Spilled(payload("6-block-1")),
                },
                StoredBlock::ReasoningSummary {
                    text: Spill::Inline("Thinking.".to_owned()),
                },
                StoredBlock::ToolUse {
                    id: "call_1".to_owned(),
                    name: "shell".to_owned(),
                    disposition: Disposition::Executable,
                    args: Spill::Inline(from_json(json!({"command": "cargo test"}))),
                    display: None,
                },
                StoredBlock::ToolUse {
                    id: "rejected-1".to_owned(),
                    name: "rejected".to_owned(),
                    disposition: Disposition::NotExecutable(RejectReason::Credential),
                    args: Spill::Inline(JsonObject::new()),
                    display: Some("[REDACTED:credential]".to_owned()),
                },
                StoredBlock::Opaque {
                    protocol: Protocol::AnthropicMessages,
                    payload: Spill::Inline(json!({"signature": "abc"})),
                },
            ],
            partial: false,
            truncated_output: false,
        }),
    ]
}

fn interrupted_outcome() -> RecordBody {
    RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(7),
        status: ToolStatus::Interrupted,
        reason: Some(DenyReason::Resumed),
        error: Some(ErrorInfo {
            class: ErrorClass::Execution,
            message: "failed".to_owned(),
        }),
        exit: Some(Exit::Code(101)),
        duration_ms: 1500,
        result: Spill::Spilled(payload("9-result")),
        capture: Some(Capture {
            stdout: CaptureStream {
                state: CaptureState::Sampled,
                bytes_total: 100,
                bytes_retained: 50,
            },
            stderr: CaptureStream {
                state: CaptureState::Complete,
                bytes_total: 0,
                bytes_retained: 0,
            },
        }),
        touched: Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(hash('a')),
            after: None,
            mode_before: Some(Mode::Executable),
            mode_after: None,
        }]),
        process: Some(ProcessOutcome {
            pgid: Some(4243),
            reaped: false,
            ownership: Ownership::Unknown,
        }),
        edit: Some(EditOutcome {
            class: EditClass::NotObservedAbsent,
        }),
        envelope: Some(Envelope {
            status: EnvelopeStatus::Unreadable,
            findings: Spill::Inline("nothing".to_owned()),
            paths: vec!["src/lib.rs".to_owned()],
            paths_omitted: 0,
            transcript: session(),
            usage: Usage::default(),
            cost_usd: Cost::default(),
        }),
    })
}

fn plain_outcome() -> RecordBody {
    RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(8),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: Some(Exit::Signal(9)),
        duration_ms: 0,
        result: Spill::Inline("ok".to_owned()),
        capture: None,
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    })
}

fn tool_bodies() -> Vec<RecordBody> {
    vec![
        RecordBody::ToolCall(ToolCall {
            op: Seq(7),
            call_id: "call_1".to_owned(),
            tool: "shell".to_owned(),
            args_display: "cargo test".to_owned(),
            origin: Origin::Model {
                output: Seq(6),
                index: 3,
            },
        }),
        RecordBody::ToolCall(ToolCall {
            op: Seq(8),
            call_id: String::new(),
            tool: "user_shell".to_owned(),
            args_display: "ls".to_owned(),
            origin: Origin::User,
        }),
        RecordBody::PermissionDecided(PermissionDecided {
            op: Seq(7),
            decision: Decision::Ask,
            rule: Some(Some(RuleRef {
                policy: Seq(3),
                index: 0,
            })),
            reason: "shell text".to_owned(),
            deny_reason: Some(None),
            policy: Seq(3),
            live_policy: SessionSeq {
                session: session(),
                seq: Seq(3),
            },
        }),
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(7),
            intent_hash: hash('d'),
            display: "cargo test".to_owned(),
            for_session: None,
        }),
        RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: Seq(7),
            intent_hash: hash('d'),
            answer: Answer::Always,
            rule: Some(Rule(from_json(json!({"executable": "/usr/bin/cargo"})))),
        }),
        RecordBody::ToolIntent(ToolIntent {
            after: None,
            read_execution: None,
            op: Seq(7),
            tool: "shell".to_owned(),
            args: Spill::Inline(from_json(json!({"command": "cargo test"}))),
            intent_hash: hash('d'),
            cwd: "/work/proj".to_owned(),
            preimage: Some(Some(Preimage {
                path: "src/lib.rs".to_owned(),
                hash: hash('a'),
                mode: Some(Mode::Executable),
            })),
            observed_absent: vec!["src/new.rs".to_owned()],
            sandbox: AppliedSandbox {
                applied: SandboxKind::Landlock,
                network: false,
                signals_scoped: Some(true),
            },
            env_policy: hash('e'),
            timeout_ms: 120_000,
            policy: Seq(3),
            child: Some(Some(session())),
            child_budget_usd: Some(Some(money("1.5"))),
        }),
        RecordBody::ProcessStarted(ProcessStarted {
            op: Seq(7),
            supervisor: ProcessIdentity {
                pid: 4242,
                start_time: 987_654,
                boot_id: "boot".to_owned(),
            },
            pgid: 4243,
        }),
        interrupted_outcome(),
        plain_outcome(),
        RecordBody::Reconciled(Reconciled {
            op: Seq(7),
            verdict: Some(Verdict::Failed),
            note: "it never started".to_owned(),
            ownership: OwnershipSettled::Resolved,
            stop: Some(StopObserved::Running),
        }),
        RecordBody::Reconciled(Reconciled {
            op: Seq(7),
            verdict: None,
            note: String::new(),
            ownership: OwnershipSettled::Resolved,
            stop: None,
        }),
    ]
}

fn undo_and_compaction_bodies() -> Vec<RecordBody> {
    vec![
        RecordBody::Checkpoint(Checkpoint {
            turn: 1,
            tree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_owned(),
            reference: "refs/oclank/checkpoints/019a6d0e/1".to_owned(),
            excluded: vec![Excluded {
                path: ".env".to_owned(),
                reason: ExclusionReason::SecretExclusion,
            }],
        }),
        RecordBody::UndoIntent(UndoIntent {
            op: Seq(10),
            checkpoint: Seq(5),
            paths: vec![
                UndoPath {
                    path: "src/lib.rs".to_owned(),
                    expected: ExpectedState::Present {
                        hash: hash('a'),
                        mode: Mode::Regular,
                    },
                    target: TargetState::Absent,
                },
                UndoPath {
                    path: "link".to_owned(),
                    expected: ExpectedState::Absent,
                    target: TargetState::Present {
                        blob: "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391".to_owned(),
                        mode: Mode::Symlink,
                    },
                },
            ],
        }),
        RecordBody::UndoOutcome(UndoOutcome {
            op: Seq(10),
            status: UndoStatus::Partial,
            restored: vec!["link".to_owned()],
            deleted: Vec::new(),
            refused: vec![RefusedPath {
                path: "src/lib.rs".to_owned(),
                reason: "baseline_mismatch".to_owned(),
            }],
        }),
        RecordBody::CompactionStarted(CompactionStarted {
            op: Seq(11),
            turn: 2,
            trigger: CompactionTrigger::Threshold,
            episode: Seq(11),
            attempt: 1,
            request_op: Seq(12),
        }),
        RecordBody::Compaction(Compaction {
            op: Seq(11),
            summary: Spill::Inline("We fixed the parser.".to_owned()),
            omitted: vec![[Seq(2), Seq(9)]],
            paths_touched: vec!["src/lib.rs".to_owned()],
            tokens_before: 1000,
            tokens_after: 100,
        }),
        RecordBody::CompactionFailed(CompactionFailed {
            op: Seq(11),
            reason: CompactionFailure::NoHeadroom,
            tokens_before: 1000,
            tokens_after: 900,
        }),
    ]
}

pub(super) fn sample_records() -> Vec<Record> {
    let bodies = [
        session_bodies(),
        request_bodies(),
        tool_bodies(),
        undo_and_compaction_bodies(),
    ];
    let mut records = vec![header(1, 1)];
    for body in bodies.into_iter().flatten() {
        let seq = Seq(records.len() as u64 + 1);
        records.push(Record {
            seq,
            at: "2026-11-03T09:00:01.000Z".to_owned(),
            body,
            redacted: false,
        });
    }
    records
}
