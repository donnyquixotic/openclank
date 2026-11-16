use super::*;

pub(super) struct Fixture {
    _scratch: Scratch,
    pub(super) data: PathBuf,
    pub(super) work: PathBuf,
    pub(super) layout: Layout,
    pub(super) effects: Arc<dyn Effects>,
    pub(super) redactor: Arc<Redactor>,
}

impl Fixture {
    pub(super) fn new(mode: PermissionMode, exclusions: &[&str]) -> Self {
        let parent = env::var_os("OCLANK_TEST_TMPDIR").map_or_else(env::temp_dir, PathBuf::from);
        let scratch = Scratch::created_in(&parent, "resume-coordinator");
        let root = fs::canonicalize(&scratch).unwrap();
        let data = root.join("data");
        let work = root.join("work");
        fs::create_dir_all(data.join("rules")).unwrap();
        fs::create_dir_all(&work).unwrap();
        let id = SessionId::generate();
        let layout = Layout::new(data.join("sessions").join(id.to_string()));
        let effects: Arc<dyn Effects> = Arc::new(FileSystem);
        let redactor = Arc::new(Redactor::new());
        let mut writer = Writer::create(
            Arc::clone(&effects),
            Arc::clone(&redactor),
            layout.clone(),
            NewSession {
                id,
                repository: work.to_str().unwrap().into(),
                worktree: work.to_str().unwrap().into(),
                git: None,
                branch: None,
                parent: None,
            },
        )
        .unwrap();
        let mut policy = builtin_policy(
            mode,
            SandboxState {
                available: true,
                kind: SandboxKind::Landlock,
                reason: None,
            },
        );
        policy.no_sandbox_flag = true;
        policy.secret_exclusions = Some(SecretExclusions::new(
            exclusions.iter().map(|text| text.parse().unwrap()),
        ));
        writer.append(RecordBody::Policy(policy)).unwrap();
        drop(writer);
        Self {
            _scratch: scratch,
            data,
            work,
            layout,
            effects,
            redactor,
        }
    }

    pub(super) fn global(&self) -> PathBuf {
        self.data.join("rules/global.toml")
    }

    pub(super) fn rules(&self) -> PathBuf {
        self.data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(self.work.to_str().unwrap().as_bytes()).as_str()
        ))
    }

    pub(super) fn project(&self, text: &str) {
        fs::create_dir_all(self.work.join(".oclank")).unwrap();
        fs::write(self.work.join(".oclank/config.toml"), text).unwrap();
    }

    pub(super) fn recover(
        &self,
        confirm: impl FnMut(&Question) -> io::Result<Consent>,
    ) -> Recovered {
        recover(
            &self.effects,
            &self.redactor,
            &self.layout,
            &self.data,
            confirm,
        )
        .unwrap()
    }

    pub(super) fn always(&self) -> Seq {
        let mut writer = open(
            Arc::clone(&self.effects),
            Arc::clone(&self.redactor),
            self.layout.clone(),
        )
        .unwrap()
        .writer;
        let op = writer.next_seq();
        let hash = ContentHash::of(b"pending");
        writer
            .append(RecordBody::ToolCall(ToolCall {
                op,
                call_id: String::new(),
                tool: "user_shell".into(),
                args_display: "pending".into(),
                origin: Origin::User,
            }))
            .unwrap();
        writer
            .append(RecordBody::PermissionDecided(PermissionDecided {
                op,
                decision: Decision::Ask,
                rule: Some(None),
                reason: "ask".into(),
                deny_reason: Some(None),
                policy: Seq(2),
                live_policy: SessionSeq {
                    session: writer.session(),
                    seq: Seq(2),
                },
            }))
            .unwrap();
        writer
            .append(RecordBody::ApprovalRequested(ApprovalRequested {
                op,
                intent_hash: hash.clone(),
                display: "pending".into(),
                for_session: None,
            }))
            .unwrap();
        writer
            .append(RecordBody::ApprovalAnswered(ApprovalAnswered {
                op,
                intent_hash: hash,
                answer: Answer::Always,
                rule: Some(Rule(
                    serde_json::from_value(
                        json!({"name":"grant", "executable":"./bin/*", "effect":"execute"}),
                    )
                    .unwrap(),
                )),
            }))
            .unwrap()
            .seq
    }
    pub(super) fn uncertain(&self) {
        self.uncertain_args(JsonObject::new());
    }

    pub(super) fn uncertain_args(&self, args: JsonObject) {
        let mut writer = open(
            Arc::clone(&self.effects),
            Arc::clone(&self.redactor),
            self.layout.clone(),
        )
        .unwrap()
        .writer;
        self.intent(&mut writer, "user_shell", args, None);
    }

    pub(super) fn intent(
        &self,
        writer: &mut Writer,
        tool: &str,
        args: JsonObject,
        child: Option<SessionId>,
    ) {
        let op = writer.next_seq();
        let hash = ContentHash::of(b"uncertain");
        writer
            .append(RecordBody::ToolCall(ToolCall {
                op,
                call_id: String::new(),
                tool: tool.into(),
                args_display: "uncertain".into(),
                origin: Origin::User,
            }))
            .unwrap();
        writer
            .append(RecordBody::PermissionDecided(PermissionDecided {
                op,
                decision: Decision::Allow,
                rule: Some(None),
                reason: "allowed".into(),
                deny_reason: Some(None),
                policy: Seq(2),
                live_policy: SessionSeq {
                    session: writer.session(),
                    seq: Seq(2),
                },
            }))
            .unwrap();
        writer
            .append(RecordBody::ToolIntent(ToolIntent {
                op,
                tool: tool.into(),
                args: Spill::Inline(args),
                intent_hash: hash,
                cwd: self.work.to_str().unwrap().into(),
                preimage: Some(None),
                after: None,
                observed_absent: Vec::new(),
                sandbox: AppliedSandbox {
                    applied: SandboxKind::None,
                    network: false,
                    signals_scoped: Some(false),
                },
                read_execution: None,
                env_policy: ContentHash::of(b"{}"),
                timeout_ms: 30_000,
                policy: Seq(2),
                child: Some(child),
                child_budget_usd: Some(child.map(|_| Money::ZERO)),
            }))
            .unwrap();
    }
    pub(super) fn ownership(&self) {
        self.uncertain_args(serde_json::from_value(json!({"argv":["sleep","100"]})).unwrap());
        let opened = open(
            Arc::clone(&self.effects),
            Arc::clone(&self.redactor),
            self.layout.clone(),
        )
        .unwrap();
        let op = opened
            .records
            .iter()
            .find_map(|record| match &record.body {
                RecordBody::ToolCall(call) => Some(call.op),
                _ => None,
            })
            .unwrap();
        let mut writer = opened.writer;
        writer
            .append(RecordBody::ToolOutcome(ToolOutcome {
                op,
                status: ToolStatus::Error,
                reason: None,
                error: None,
                exit: None,
                duration_ms: 1,
                result: Spill::Inline(String::new()),
                capture: None,
                touched: None,
                process: Some(ProcessOutcome {
                    pgid: Some(77),
                    reaped: false,
                    ownership: Ownership::Unknown,
                }),
                edit: None,
                envelope: None,
            }))
            .unwrap();
    }
    pub(super) fn interrupted_child(&self) -> Layout {
        let opened = open(
            Arc::clone(&self.effects),
            Arc::clone(&self.redactor),
            self.layout.clone(),
        )
        .unwrap();
        let mut policy = latest(&opened.records).clone();
        policy.source = ConfigSource::Parent;
        let mut root = opened.writer;
        let id = SessionId::generate();
        let layout = self.layout.sibling(id).unwrap();
        let mut child = Writer::create(
            Arc::clone(&self.effects),
            Arc::clone(&self.redactor),
            layout.clone(),
            NewSession {
                id,
                repository: self.work.to_str().unwrap().into(),
                worktree: self.work.to_str().unwrap().into(),
                git: None,
                branch: None,
                parent: Some(ParentRef {
                    session: root.session(),
                    op: root.next_seq(),
                }),
            },
        )
        .unwrap();
        child.append(RecordBody::Policy(policy)).unwrap();
        self.intent(&mut root, "delegate", JsonObject::new(), Some(id));
        self.intent(&mut child, "user_shell", JsonObject::new(), None);
        self.intent(&mut child, "user_shell", JsonObject::new(), None);
        layout
    }
}
