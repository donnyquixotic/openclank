//! Held facts and current-source completions exercise ordinary allow authority transitions.

use super::*;
use crate::permissions::source_load::{PolicySource, Request, SourceFuture};
use crate::permissions::{
    CommandArgumentFact, CommandArgumentKind, CommandPath, CommandSpelling, candidate_words,
};
use crate::record::ProcessIdentity;
use std::collections::BTreeMap;

type Configuration = (Vec<String>, Duration);
type Configurations = Arc<Mutex<Vec<Configuration>>>;
pub(super) enum When {
    Call,
    Allow,
    Intent,
}
pub(super) struct Case {
    pub(super) policy: Policy,
    pub(super) commands: CommandRules,
    pub(super) argv: Vec<String>,
    pub(super) program: &'static str,
    pub(super) lookup: &'static str,
    pub(super) paths: Vec<(&'static str, &'static str, &'static str, bool)>,
    pub(super) unavailable: Vec<&'static str>,
    pub(super) configuration_fails: bool,
    pub(super) reload: Option<(When, Policy, CommandRules)>,
    pub(super) turns: u32,
    pub(super) ending: Ending,
    pub(super) answer: PromptAnswer,
}
pub(super) struct Run {
    pub(super) records: Vec<RecordBody>,
    pub(super) changes: Vec<String>,
    pub(super) spawned: usize,
    pub(super) prepared: usize,
    pub(super) configured: Vec<Configuration>,
}
impl Case {
    pub(super) fn new(text: &str) -> Self {
        let (policy, commands) = source(text);
        Self::from_loaded(policy, commands)
    }
    pub(super) fn from_loaded(policy: Policy, commands: CommandRules) -> Self {
        Self {
            policy,
            commands,
            argv: vec!["native".into()],
            program: "/native",
            lookup: "/native",
            paths: vec![],
            unavailable: vec![],
            configuration_fails: false,
            reload: None,
            turns: 1,
            ending: Ending::Exec,
            answer: PromptAnswer::No,
        }
    }
    pub(super) fn run(self) -> Run {
        let fs = SimFs::new();
        let spawned = Arc::new(AtomicUsize::new(0));
        let prepared = Arc::new(AtomicUsize::new(0));
        let configured = Arc::new(Mutex::new(vec![]));
        let args = serde_json::json!({"argv":self.argv,"timeout_s":5}).to_string();
        let replies = (0..self.turns)
            .flat_map(|_| [calls(&[("call", "shell", &args)]), reply("done")])
            .collect();
        let provider = Arc::new(FakeProvider::new(replies));
        let description = Arc::new(Description::new(&self));
        let mut config = setup(provider, &PLAIN);
        config.policy = self.policy;
        config.commands = self.commands;
        config.shell = Some(Arc::new(BackendFacts {
            inner: Backend {
                fs: fs.clone(),
                spawned: Arc::clone(&spawned),
                result: 0,
                during_prepare: None,
            },
            description,
            prepared: Arc::clone(&prepared),
            configured: Arc::clone(&configured),
        }));
        let hook = self.reload.as_ref().map(|(when, _, _)| match when {
            When::Call => 0,
            When::Allow => 1,
            When::Intent => 2,
        });
        if let Some((_, policy, commands)) = self.reload {
            config.sources = Some(Arc::new(Next(Mutex::new(Some((policy, commands))))));
        }
        let (sender, receiver) = mpsc::channel(32);
        let front = sender.clone();
        let mut fired = false;
        let records = Arc::new(Mutex::new(vec![]));
        let seen = Arc::clone(&records);
        let changes = Arc::new(Mutex::new(vec![]));
        let displayed = Arc::clone(&changes);
        let ending = self.ending;
        let answer = self.answer;
        let turns = self.turns;
        let session = Session::start(
            writer(&fs),
            config,
            Box::new(move |event| match event.kind {
                EventKind::Change { display, .. } => displayed.lock().unwrap().push(display),
                EventKind::Record(appended) => {
                    let body = &appended.record.body;
                    let at = match body {
                        RecordBody::ToolCall(_) => Some(0),
                        RecordBody::PermissionDecided(decision)
                            if decision.decision == Decision::Allow =>
                        {
                            Some(1)
                        }
                        RecordBody::ToolIntent(_) => Some(2),
                        _ => None,
                    };
                    if !fired && hook.is_some() && at == hook {
                        fired = true;
                        front.try_send(Command::ReloadPermissions).unwrap();
                    }
                    if let RecordBody::ApprovalRequested(request) = body
                        && ending == Ending::Interactive
                    {
                        front
                            .try_send(Command::Answer {
                                op: request.op,
                                answer,
                            })
                            .unwrap();
                    }
                    if let RecordBody::TurnFinished(turn) = body {
                        front
                            .try_send(if turn.turn < turns {
                                submission()
                            } else {
                                Command::Quit
                            })
                            .unwrap();
                    }
                    seen.lock().unwrap().push(appended.record.body);
                }
                _ => {}
            }),
        )
        .unwrap();
        sender.try_send(submission()).unwrap();
        block_on(session.run(receiver, ending, CancellationToken::new())).unwrap();
        let records = records.lock().unwrap().clone();
        let changes = changes.lock().unwrap().clone();
        let configured = configured.lock().unwrap().clone();
        Run {
            records,
            changes,
            configured,
            spawned: spawned.load(Ordering::SeqCst),
            prepared: prepared.load(Ordering::SeqCst),
        }
    }
}
fn submission() -> Command {
    Command::Submit(crate::frontend::Submission {
        text: "go".into(),
        attachments: vec![],
        images: vec![],
        source: InputSource::Stdin,
    })
}
struct Next(Mutex<Option<(Policy, CommandRules)>>);
impl PolicySource for Next {
    fn attempt(&self, _: Request) -> SourceFuture {
        let (policy, commands) = self
            .0
            .lock()
            .unwrap()
            .take()
            .expect("one explicit source pass");
        Box::pin(async move {
            Ok(Attempt::Ready(Ready {
                loaded: Loaded {
                    policy,
                    commands,
                    max_mode: PermissionMode::FullAuto,
                    diagnostics: vec![],
                },
                deferred: None,
            }))
        })
    }
}
struct Name {
    absolute: Spelling,
    relative: Option<Spelling>,
    text: String,
}
impl Name {
    fn new(text: &str) -> Self {
        let mut parts = if text.starts_with('/') {
            vec![]
        } else {
            vec!["work".to_owned(), "proj".to_owned()]
        };
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(part.to_owned()),
            }
        }
        let spelling = |parts: &[String]| {
            Spelling::new(
                parts.iter().map(|part| part.as_bytes().to_vec()).collect(),
                SpellingRole::Traversed,
            )
            .unwrap()
        };
        let relative = parts
            .starts_with(&["work".into(), "proj".into()])
            .then(|| spelling(&parts[2..]));
        Self {
            text: format!("/{}", parts.join("/")),
            absolute: spelling(&parts),
            relative,
        }
    }
    fn lend(&self) -> CommandSpelling<'_> {
        CommandSpelling {
            restriction_spelling: self.relative.as_ref().unwrap_or(&self.absolute),
            absolute_spelling: &self.absolute,
        }
    }
}
struct Locations {
    names: [Name; 2],
    outside_git: bool,
}
impl Locations {
    fn lend(&self) -> CommandPath<'_> {
        CommandPath {
            spellings: self.names.each_ref().map(Name::lend),
            worktree: self.names[0]
                .relative
                .as_ref()
                .zip(self.names[1].relative.as_ref())
                .map(|(left, right)| [left, right]),
            outside_git: self.outside_git,
        }
    }
}
enum Kind {
    Empty,
    Unavailable,
    Bare(Locations),
    Path(Locations),
}
struct Argument {
    value: String,
    kind: Kind,
}
struct Description {
    program: &'static str,
    lookup: &'static str,
    executable: [Name; 2],
    arguments: Vec<Argument>,
    configuration_fails: bool,
}
impl Description {
    fn new(case: &Case) -> Self {
        let mut arguments = Vec::<Argument>::new();
        for value in case.argv[1..].iter().flat_map(|word| candidate_words(word)) {
            if arguments.iter().any(|argument| argument.value == value) {
                continue;
            }
            let override_path = case.paths.iter().find(|(name, _, _, _)| *name == value);
            let locations = |lexical: &str, resolved: &str, outside_git| Locations {
                names: [Name::new(lexical), Name::new(resolved)],
                outside_git,
            };
            let kind = if case.unavailable.contains(&value.as_ref()) {
                Kind::Unavailable
            } else if let Some((_, lexical, resolved, git)) = override_path {
                Kind::Path(locations(lexical, resolved, *git))
            } else if value.is_empty() {
                Kind::Empty
            } else if value.contains('/') || value.starts_with('.') {
                Kind::Path(locations(&value, &value, true))
            } else {
                Kind::Bare(locations(&value, &value, true))
            };
            arguments.push(Argument {
                value: value.into_owned(),
                kind,
            });
        }
        Self {
            program: case.program,
            lookup: case.lookup,
            executable: [Name::new(case.lookup), Name::new(case.program)],
            arguments,
            configuration_fails: case.configuration_fails,
        }
    }
}
struct BackendFacts {
    inner: Backend,
    description: Arc<Description>,
    prepared: Arc<AtomicUsize>,
    configured: Configurations,
}
struct Invocation {
    inner: Box<dyn PreparedCommand>,
    description: Arc<Description>,
    configured: Configurations,
    timeout: Duration,
    env: ContentHash,
}
impl CommandBackend for BackendFacts {
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure> {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Invocation {
            inner: self.inner.prepare(call, stop)?,
            description: Arc::clone(&self.description),
            configured: Arc::clone(&self.configured),
            timeout: call.timeout(),
            env: ContentHash::of(b"{}"),
        }))
    }
}
impl PreparedCommand for Invocation {
    fn facts(&self) -> CommandFacts<'_> {
        let inner = self.inner.facts();
        let description = &self.description;
        let mut values = self
            .argv()
            .iter()
            .map(String::as_bytes)
            .chain([
                description.program.as_bytes(),
                description.lookup.as_bytes(),
            ])
            .collect::<Vec<_>>();
        let mut spellings = description.executable.each_ref().map(Name::lend).to_vec();
        let arguments = description
            .arguments
            .iter()
            .map(|argument| {
                let kind = match &argument.kind {
                    Kind::Empty => CommandArgumentKind::Empty,
                    Kind::Unavailable => CommandArgumentKind::Unavailable,
                    Kind::Bare(path) => {
                        values.extend(path.names.iter().map(|name| name.text.as_bytes()));
                        CommandArgumentKind::BareMissing(path.lend())
                    }
                    Kind::Path(path) => {
                        values.extend(path.names.iter().map(|name| name.text.as_bytes()));
                        let path = path.lend();
                        spellings.extend(path.spellings);
                        CommandArgumentKind::Path(path)
                    }
                };
                CommandArgumentFact {
                    value: &argument.value,
                    kind,
                }
            })
            .collect();
        CommandFacts {
            values,
            spellings,
            arguments,
            data_roots: inner.data_roots,
            names: [
                self.argv()[0].rsplit('/').next().unwrap(),
                description.lookup.rsplit('/').next().unwrap(),
                description.program.rsplit('/').next().unwrap(),
            ],
            canonical: description.program,
            worktree_components: description.executable[1]
                .relative
                .as_ref()
                .map(|name| name.components().iter().map(Vec::as_slice).collect()),
            words: &self.argv()[1..],
            floor_paths: inner.floor_paths,
        }
    }
    fn lookup(&self) -> &str {
        self.description.lookup
    }
    fn argv(&self) -> &[String] {
        self.inner.argv()
    }
    fn timeout(&self) -> Duration {
        self.timeout
    }
    fn env_policy(&self) -> &ContentHash {
        &self.env
    }
    fn configure_rule(&mut self, pass: &[String], timeout: Duration) -> Result<(), CommandFailure> {
        self.configured
            .lock()
            .unwrap()
            .push((pass.to_vec(), timeout));
        if self.description.configuration_fails {
            return Err(CommandFailure::Preparation(
                "selected environment is unavailable".into(),
            ));
        }
        self.timeout = timeout;
        let map: BTreeMap<_, _> = pass.iter().map(|name| (name, "fixture")).collect();
        self.env = ContentHash::of(&serde_json::to_vec(&map).unwrap());
        Ok(())
    }
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        spawned: &mut dyn FnMut(),
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        stop.check()?;
        self.inner.run(context, stop, spawned, started)
    }
}
