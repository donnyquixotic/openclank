//! Owned record fixtures exercise query provenance without constructing a native query runner.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use crate::provider::Disposition;
use crate::record::sim::SimFs;
use crate::record::*;
use crate::redact::Redactor;

mod recovery;
mod schema;

struct Fixture {
    fs: SimFs,
    layout: Layout,
    writer: Writer,
    records: Vec<Record>,
    parent: Op,
    output: Seq,
}

impl Fixture {
    fn new() -> Self {
        let fs = SimFs::new();
        fs.put_dir(Path::new("/data/sessions"));
        let layout = Layout::new(PathBuf::from("/data/sessions/query"));
        let writer = Writer::create(
            Arc::new(fs.clone()),
            Arc::new(Redactor::new()),
            layout.clone(),
            NewSession {
                id: SessionId::generate(),
                repository: "/work/proj".into(),
                worktree: "/work/proj".into(),
                git: Some(
                    GitDirectories::new("/work/proj/.git".into(), "/work/proj/.git".into())
                        .unwrap(),
                ),
                branch: None,
                parent: None,
            },
        )
        .unwrap();
        let header = serde_json::from_slice(&fs.snapshot()[&layout.segment(1)]).unwrap();
        let mut fixture = Self {
            fs,
            layout,
            writer,
            records: vec![header],
            parent: Seq(0),
            output: Seq(0),
        };
        fixture.append(RecordBody::Policy(crate::permissions::builtin_policy(
            PermissionMode::Ask,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        )));
        fixture.append(RecordBody::TurnStarted(TurnStarted {
            turn: 1,
            inputs: vec![],
            policy: Seq(2),
            bindings: Seq(2),
            depth: 0,
            tools: Some(OfferedTools::new(vec!["git".into()]).unwrap()),
            context: ContextSummary {
                prefix_hash: hash(),
                estimated_tokens: 0,
            },
        }));
        let request = fixture.writer.next_seq();
        fixture.append(value(json!({"type":"request_reserved", "op":request, "attempt":1,
            "purpose":"turn", "role":"implementer", "endpoint":"local", "model":"fixture",
            "reservation_usd":"0", "budget_remaining_usd":null, "prefix_hash":hash(), "output_limit":10})));
        fixture.output = fixture.append(RecordBody::ModelOutput(ModelOutput {
            op: request,
            attempt: 1,
            content: vec![StoredBlock::ToolUse {
                id: "remote".into(),
                name: "git".into(),
                disposition: Disposition::Executable,
                args: Spill::Inline(
                    serde_json::from_value(json!({"operation":"fetch", "remote":"origin"}))
                        .unwrap(),
                ),
                display: None,
            }],
            partial: false,
            truncated_output: false,
        }));
        fixture.append(value(json!({"type":"request_outcome", "op":request, "attempt":1,
            "status":"completed", "error":null, "usage":{"input":0,"output":0,"cache_read":0,"cache_write":0,"reported":true},
            "accounting":"settled", "cost_usd":{"charged":"0","uncertain":"0"}, "stop_reason":"tool_use"})));
        fixture.parent = fixture.writer.next_seq();
        fixture.append(RecordBody::ToolCall(ToolCall {
            op: fixture.parent,
            call_id: "remote".into(),
            tool: "git".into(),
            args_display: String::new(),
            origin: Origin::Model {
                output: fixture.output,
                index: 0,
            },
        }));
        fixture
    }

    fn append(&mut self, body: RecordBody) -> Seq {
        let appended = self.writer.append(body).unwrap();
        self.records.push(appended.record);
        appended.seq
    }

    fn body_mut(&mut self, seq: Seq) -> &mut RecordBody {
        &mut self
            .records
            .iter_mut()
            .find(|record| record.seq == seq)
            .unwrap()
            .body
    }

    fn rehash(&mut self, seq: Seq) {
        let RecordBody::ToolIntent(intent) = self.body_mut(seq) else {
            unreachable!()
        };
        let Spill::Inline(args) = &intent.args else {
            unreachable!()
        };
        intent.intent_hash = intent_hash("git", args, &intent.cwd, None, &[]);
    }

    fn query(&mut self) -> Op {
        let op = self.writer.next_seq();
        self.append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: String::new(),
            tool: "git".into(),
            args_display: String::new(),
            origin: Origin::Engine(EngineOrigin {
                parent: self.parent,
            }),
        }));
        op
    }

    fn intent(&mut self, op: Op, urls: bool) -> Seq {
        let mut words = vec![
            "git",
            "--no-pager",
            "-C",
            "/work/proj",
            "--git-dir=/work/proj/.git",
            "--work-tree=/work/proj",
        ];
        words.extend(if urls {
            vec!["remote", "get-url", "--all", "--", "origin"]
        } else {
            vec![
                "config",
                "--null",
                "--list",
                "--show-origin",
                "--show-scope",
                "--includes",
            ]
        });
        let arguments = serde_json::from_value(json!({"query":if urls { "remote_urls" } else { "config" }, "lookup":"/usr/bin/git", "argv":words})).unwrap();
        let fingerprint = intent_hash("git", &arguments, "/work/proj", None, &[]);
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: "git".into(),
            args: Spill::Inline(arguments),
            intent_hash: fingerprint,
            cwd: "/work/proj".into(),
            preimage: Some(None),
            after: None,
            observed_absent: vec![],
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: true,
                signals_scoped: Some(false),
            },
            read_execution: None,
            env_policy: hash(),
            timeout_ms: 10_000,
            policy: Seq(2),
            child: Some(None),
            child_budget_usd: Some(None),
        }))
    }

    fn started(&mut self, op: Op) {
        self.append(RecordBody::ProcessStarted(ProcessStarted {
            op,
            supervisor: ProcessIdentity {
                pid: 40,
                start_time: 2,
                boot_id: "fixture".into(),
            },
            pgid: 41,
        }));
    }

    fn outcome(&mut self, op: Op, ownership: Ownership) {
        self.append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: Some(Exit::Code(0)),
            duration_ms: 1,
            result: Spill::Inline("Internal check output was not recorded.".into()),
            capture: None,
            touched: None,
            process: Some(ProcessOutcome {
                pgid: Some(41),
                reaped: ownership == Ownership::Known,
                ownership,
            }),
            edit: None,
            envelope: None,
        }));
    }

    fn successful_query(&mut self, urls: bool) -> Op {
        let op = self.query();
        self.intent(op, urls);
        self.started(op);
        self.outcome(op, Ownership::Known);
        op
    }

    fn approve(&mut self) {
        let RecordBody::Header(header) = &self.records[0].body else {
            panic!("missing fixture header");
        };
        let session = header.session;
        self.append(value(
            json!({"type":"permission_decided", "op":self.parent, "decision":"ask", "rule":null,
            "reason":"Git needs approval.", "deny_reason":null, "policy":2,
            "live_policy":{"session":session, "seq":2}}),
        ));
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op: self.parent,
            intent_hash: hash(),
            display: "Fetch from origin?".into(),
        }));
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: self.parent,
            intent_hash: hash(),
            answer: Answer::Yes,
            rule: None,
        }));
    }

    fn install(mut self, pending: bool) -> (SimFs, Layout) {
        self.writer.sync_pending().unwrap();
        let mut bytes = Vec::new();
        for record in &self.records {
            bytes.extend(serde_json::to_vec(record).unwrap());
            bytes.push(b'\n');
        }
        if pending {
            bytes.extend_from_slice(br#"{"torn"#);
            self.fs.put(&self.layout.repair_marker_tmp(), b"leftover");
            self.fs.put(
                &self
                    .layout
                    .payload(&PayloadKey::try_from("999-result".to_owned()).unwrap()),
                b"orphan",
            );
        }
        self.fs.put(&self.layout.segment(1), &bytes);
        (self.fs, self.layout)
    }
}

fn hash() -> ContentHash {
    ContentHash::of(b"fixture")
}

fn value(value: serde_json::Value) -> RecordBody {
    serde_json::from_value(value).unwrap()
}

fn snapshot(fs: &SimFs, layout: &Layout) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut snapshot = fs.snapshot();
    snapshot.remove(&layout.lock());
    snapshot
}

fn opened(fs: &SimFs, layout: &Layout) -> Result<Opened, OpenError> {
    open(
        Arc::new(fs.clone()),
        Arc::new(Redactor::new()),
        layout.clone(),
    )
}

fn assert_refused(fixture: Fixture, expected: GitQueryIdentityError) {
    let (fs, layout) = fixture.install(true);
    let before = snapshot(&fs, &layout);
    let error = opened(&fs, &layout).err().unwrap();
    assert!(
        matches!(error, OpenError::InconsistentGitQuery { kind, .. } if kind == expected),
        "{error}"
    );
    assert_eq!(snapshot(&fs, &layout), before);
}
