//! The shell in a session: how the mode and the rules decide a command,
//! what its prompt offers, and what "always" saves.

use std::fs;
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;

use super::*;
use crate::capture::CaptureContext;
use crate::frontend::{Command, Permissions, PromptAnswer};
use crate::permissions::RuleFiles;
use crate::record::{
    ContentHash, Decision, DenyReason, Exit, Ownership, ProcessIdentity, ProcessOutcome,
    ToolOutcome, ToolStatus,
};
use crate::scratch::Scratch;
use crate::tools::command::{CommandBackend, CommandFailure, PreparedCommand, ReleasedCommand};
use crate::tools::{FileTools, ShellCall, Stop};
use crate::workspace::Workspace;

/// Runs nothing, and remembers each command it was asked to run.
#[derive(Default)]
struct Backend {
    ran: Arc<Mutex<Vec<String>>>,
}

struct Prepared {
    command: String,
    ran: Arc<Mutex<Vec<String>>>,
    environment: ContentHash,
}

impl CommandBackend for Backend {
    fn prepare(
        &self,
        call: &ShellCall,
        _: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure> {
        Ok(Box::new(Prepared {
            command: call.command().to_owned(),
            ran: Arc::clone(&self.ran),
            environment: ContentHash::of(b"{}"),
        }))
    }
}

impl PreparedCommand for Prepared {
    fn timeout(&self) -> Duration {
        Duration::from_secs(5)
    }

    fn env_policy(&self) -> &ContentHash {
        &self.environment
    }

    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        _: &Stop,
        _: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        self.ran.lock().unwrap().push(self.command);
        let empty = || {
            context
                .collector()
                .and_then(crate::capture::CaptureCollector::finish)
        };
        Ok(ReleasedCommand {
            status: ToolStatus::Ok,
            error: None,
            message: "Command exited with code 0.".to_owned(),
            exit: Some(Exit::Code(0)),
            process: ProcessOutcome {
                pgid: None,
                reaped: true,
                ownership: Ownership::Known,
            },
            duration: Duration::ZERO,
            stdout: empty(),
            stderr: empty(),
        })
    }
}

/// A repository at `repo` with the configuration and data directories
/// beside it, and `rules` as the global rules file.
struct Project {
    scratch: Scratch,
    files: RuleFiles,
}

impl Project {
    fn new(rules: &str) -> Self {
        let scratch = Scratch::new();
        scratch.file("config/rules.toml", rules);
        scratch.file("repo/src/main.rs", "fn main() {}\n");
        fs::create_dir_all(scratch.join("repo/.git")).unwrap();
        let files = RuleFiles::new(
            &workspace(&scratch),
            Some(&scratch.join("config")),
            &scratch.join("data"),
        );
        Self { scratch, files }
    }

    fn saved(&self) -> String {
        fs::read_to_string(self.files.project()).unwrap_or_default()
    }
}

fn workspace(scratch: &Path) -> Workspace {
    Workspace::open(&scratch.join("repo"), &[]).unwrap()
}

/// How the test answers a prompt.
#[derive(Clone, Copy)]
enum Reply {
    Answer(PromptAnswer),
    /// Always, saving the rules this lists.
    Always(&'static str),
}

const NO: Reply = Reply::Answer(PromptAnswer::No);

/// What one interactive turn in `mode` recorded and ran: the model makes
/// each shell call of `commands` before it answers, and each prompt is
/// answered with the next of `answers`.
struct Ran {
    bodies: Vec<RecordBody>,
    commands: Vec<String>,
    events: Vec<Event>,
}

fn turn(project: &Project, mode: PermissionMode, commands: &[&str], answers: Vec<Reply>) -> Ran {
    turn_with(project, mode, commands, answers, &[], &|| {})
}

/// As [`turn`], with `before` waiting for the session as it starts, and
/// `started` run once the session has read its first rules.
fn turn_with(
    project: &Project,
    mode: PermissionMode,
    commands: &[&str],
    answers: Vec<Reply>,
    before: &[Command],
    started: &dyn Fn(),
) -> Ran {
    let args: Vec<String> = commands
        .iter()
        .map(|command| serde_json::json!({ "command": command }).to_string())
        .collect();
    let calls: Vec<(String, &str, &str)> = args
        .iter()
        .enumerate()
        .map(|(index, args)| (format!("c{index}"), "shell", args.as_str()))
        .collect();
    let calls: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|(id, name, args)| (id.as_str(), *name, *args))
        .collect();
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![fake::calls(&calls), reply("done")]));
    let backend = Backend::default();
    let ran = Arc::clone(&backend.ran);
    let mut setup = setup(provider, &PLAIN);
    setup.policy = Policy { mode, ..policy() };
    setup.rules = project.files.load();
    setup.rule_files = Some(project.files.clone());
    setup.files = Some(Arc::new(FileTools::new(
        workspace(&project.scratch),
        None,
        &crate::permissions::Exclusions::default(),
    )));
    setup.shell = Some(Arc::new(backend));
    let (sender, receiver) = mpsc::channel(64);
    for command in before {
        sender.try_send(command.clone()).unwrap();
    }
    let answers = Mutex::new(answers.into_iter());
    let last = Mutex::new(Seq(0));
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&events);
    let sink = move |event: Event| {
        seen.lock().unwrap().push(event.clone());
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        let op = match &appended.record.body {
            RecordBody::ApprovalRequested(requested) => requested.op,
            // A refused answer leaves the prompt open for the next one.
            RecordBody::Error(error) if error.class == "answer" => *last.lock().unwrap(),
            RecordBody::TurnFinished(_) => {
                sender.try_send(Command::Quit).unwrap();
                return;
            }
            _ => return,
        };
        *last.lock().unwrap() = op;
        let reply = answers
            .lock()
            .unwrap()
            .next()
            .expect("an unexpected prompt");
        let command = match reply {
            Reply::Answer(answer) => Command::Answer { op, answer },
            Reply::Always(rules) => Command::AnswerAlways {
                op,
                rules: rules.to_owned(),
            },
        };
        sender.try_send(command).unwrap();
    };
    let mut session = Session::start(writer(&fs), setup, Box::new(sink)).unwrap();
    started();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(receiver, Ending::Interactive, CancellationToken::new())).unwrap();
    let commands = ran.lock().unwrap().clone();
    let events = events.lock().unwrap().clone();
    Ran {
        bodies: files::bodies_of(&fs),
        commands,
        events,
    }
}

impl Ran {
    /// The rules each prompt offered to save.
    fn prompts(&self) -> Vec<Vec<String>> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::ApprovalRequested(requested) => Some(requested.always.clone()),
                _ => None,
            })
            .collect()
    }

    fn decisions(&self) -> Vec<Decision> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::PermissionDecided(decided) => Some(decided.decision),
                _ => None,
            })
            .collect()
    }

    fn outcomes(&self) -> Vec<&ToolOutcome> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::ToolOutcome(outcome) => Some(outcome),
                _ => None,
            })
            .collect()
    }

    fn permissions(&self) -> Vec<&Permissions> {
        self.events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::Permissions(permissions) => Some(permissions),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn every_mode_offers_the_shell() {
    let project = Project::new("");
    for mode in [
        PermissionMode::ReadOnly,
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
    ] {
        let ran = turn(&project, mode, &[], Vec::new());
        let offered = ran.bodies.iter().find_map(|body| match body {
            RecordBody::TurnStarted(started) => started.tools.clone(),
            _ => None,
        });
        assert!(
            offered.unwrap().as_slice().contains(&"shell".to_owned()),
            "{mode:?}"
        );
    }
}

#[test]
fn a_read_only_command_runs_at_once_and_another_asks() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::Ask,
        &["git status && ls src", "cargo build --release"],
        vec![NO],
    );
    assert_eq!(ran.decisions(), [Decision::Allow, Decision::Ask]);
    assert_eq!(ran.prompts(), [vec!["cargo build".to_owned()]]);
    assert_eq!(ran.commands, ["git status && ls src"]);
    let denied = ran.outcomes()[1];
    assert_eq!(
        (denied.status, denied.reason),
        (ToolStatus::Denied, Some(DenyReason::User))
    );
}

#[test]
fn always_saves_the_shown_rules_which_apply_at_once() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::Ask,
        &["cargo build --release && npm test", "cargo build -p core"],
        vec![Reply::Always("cargo build; npm test")],
    );
    assert_eq!(
        ran.prompts(),
        [vec!["cargo build".to_owned(), "npm test".to_owned()]]
    );
    assert_eq!(
        ran.commands,
        ["cargo build --release && npm test", "cargo build -p core"]
    );
    assert_eq!(project.saved(), "allow = [\"cargo build\", \"npm test\"]\n");
    let answered = ran.bodies.iter().find_map(|body| match body {
        RecordBody::ApprovalAnswered(answered) => Some(answered.answer),
        _ => None,
    });
    assert_eq!(answered, Some(crate::record::Answer::Always));
}

#[test]
fn an_edited_always_saves_what_you_left_and_only_that_applies() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::Ask,
        &["npm run build", "npm run build -- --prod", "npm run lint"],
        vec![Reply::Always("npm run build"), NO],
    );
    assert_eq!(ran.prompts()[0], ["npm run"]);
    assert_eq!(ran.commands, ["npm run build", "npm run build -- --prod"]);
    assert_eq!(project.saved(), "allow = [\"npm run build\"]\n");
    let saved = ran.bodies.iter().find_map(|body| match body {
        RecordBody::ApprovalAnswered(answered) => Some(answered.always.clone()),
        _ => None,
    });
    assert_eq!(saved, Some(vec!["npm run build".to_owned()]));
}

#[test]
fn an_edited_rule_that_is_not_plain_words_is_refused_and_the_prompt_stays() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::Ask,
        &["make all"],
        vec![Reply::Always("make > out"), Reply::Always("make")],
    );
    assert_eq!(ran.commands, ["make all"]);
    assert_eq!(project.saved(), "allow = [\"make\"]\n");
    assert!(ran.bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.class == "answer"
    )));
}

#[test]
fn a_deny_rule_refuses_without_asking() {
    let project = Project::new("deny = [\"make clean\"]\n");
    let ran = turn(
        &project,
        PermissionMode::Ask,
        &["ls && make clean"],
        Vec::new(),
    );
    assert_eq!(ran.decisions(), [Decision::Deny]);
    assert_eq!(ran.commands, Vec::<String>::new());
    let refused = ran.outcomes()[0];
    assert_eq!(
        (refused.status, refused.reason),
        (ToolStatus::Denied, Some(DenyReason::Rule))
    );
}

#[test]
fn the_rules_are_read_again_as_the_turn_starts() {
    let project = Project::new("");
    let rules = project.scratch.join("config/rules.toml");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        &["make all"],
        Vec::new(),
        &[],
        &|| {
            fs::write(&rules, "allow = [\"make\"]\n").unwrap();
        },
    );
    assert_eq!(ran.commands, ["make all"]);
}

#[test]
fn read_only_offers_no_always_and_refuses_one() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::ReadOnly,
        &["make"],
        vec![Reply::Always("make"), NO],
    );
    assert_eq!(ran.prompts(), [Vec::<String>::new()]);
    assert_eq!(ran.commands, Vec::<String>::new());
    assert!(ran.bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.class == "answer"
    )));
}

#[test]
fn permissions_shows_the_mode_and_every_rule_with_its_source() {
    let project = Project::new("allow = [\"cargo test\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        &[],
        Vec::new(),
        &[
            Command::SetMode(PermissionMode::AutoEdit),
            Command::ShowPermissions,
        ],
        &|| {},
    );
    let [shown] = ran.permissions()[..] else {
        panic!("{:?}", ran.permissions());
    };
    assert_eq!(shown.mode, PermissionMode::AutoEdit);
    let listed: Vec<(Decision, &str, bool)> = shown
        .rules
        .iter()
        .map(|rule| (rule.decision, rule.rule.as_str(), rule.source.is_some()))
        .collect();
    assert_eq!(listed[4], (Decision::Ask, "git push", false));
    assert_eq!(listed[5], (Decision::Allow, "cargo test", true));
    assert!(
        shown.rules[5]
            .source
            .as_deref()
            .unwrap()
            .ends_with("rules.toml")
    );
    assert!(ran.bodies.iter().any(|body| matches!(
        body,
        RecordBody::Policy(policy) if policy.mode == PermissionMode::AutoEdit
            && policy.source == ConfigSource::Command
    )));
}
