//! The shell in a session: how the mode and the rules decide a command,
//! what its prompt offers, and what "always" saves.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Permissions, PromptAnswer};
use crate::permissions::Decision;
use crate::permissions::RuleFiles;
use crate::record::{DenyReason, Exit, Sandbox, ToolIntent, ToolOutcome, ToolStatus};
use crate::scratch::Scratch;
use crate::tools::command::{AutoRuns, CommandBackend, CommandError, Shell};
use crate::tools::{FileTools, MAX_TIMEOUT_S, ShellCall, Stop, Stopped};
use crate::workspace::Workspace;

mod allow_rules;

/// Runs nothing: remembers each command it was asked to run and where,
/// does to the files what `effect` does for it, prints `output` and ends as
/// `end` says. Auto mode starts as `auto` says.
pub(super) struct Backend {
    pub(super) ran: Arc<Mutex<Vec<String>>>,
    pub(super) placed: Arc<Mutex<Vec<Sandbox>>>,
    pub(super) effect: Arc<dyn Fn(&str) + Send + Sync>,
    pub(super) output: Vec<u8>,
    end: fn() -> Result<Exit, CommandError>,
    pub(super) auto: Result<AutoRuns, String>,
    /// Whether [`CommandBackend::drop_sandbox`] was called.
    pub(super) dropped: Arc<Mutex<bool>>,
    /// What the last [`CommandBackend::set_network`] asked for.
    network: Mutex<Option<bool>>,
    /// Set for commands that run on, as a server does: once its output is
    /// printed, each runs until it's stopped, or until this holds the code
    /// it exits with.
    pub(super) runs_on: Option<Arc<Mutex<Option<i32>>>>,
    pub(super) shell: Shell,
}

impl Default for Backend {
    fn default() -> Self {
        Self {
            ran: Arc::default(),
            placed: Arc::default(),
            effect: Arc::new(|_| {}),
            output: Vec::new(),
            end: || Ok(Exit::Code(0)),
            auto: Ok(AutoRuns::Sandboxed),
            dropped: Arc::default(),
            network: Mutex::default(),
            runs_on: None,
            shell: Shell::Bash,
        }
    }
}

impl CommandBackend for Backend {
    fn run(
        &self,
        call: &ShellCall,
        sandbox: Sandbox,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError> {
        self.ran.lock().unwrap().push(call.command().to_owned());
        self.placed.lock().unwrap().push(sandbox);
        (self.effect)(call.command());
        for chunk in self.output.chunks(4096) {
            output(chunk);
        }
        let Some(exit) = &self.runs_on else {
            return (self.end)();
        };
        loop {
            stop.check()?;
            if let Some(code) = *exit.lock().unwrap() {
                return Ok(Exit::Code(code));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn locate(&self, _: &str) -> Option<PathBuf> {
        None
    }

    fn shell(&self) -> Shell {
        self.shell
    }

    fn auto(&self) -> Result<AutoRuns, String> {
        if *self.dropped.lock().unwrap() {
            return Ok(AutoRuns::Unsandboxed);
        }
        let network = *self.network.lock().unwrap();
        self.auto.clone().map(|auto| match (auto, network) {
            (AutoRuns::Unsandboxed, _) | (_, None) => auto,
            (_, Some(true)) => AutoRuns::SandboxedWithNetwork,
            (_, Some(false)) => AutoRuns::Sandboxed,
        })
    }

    fn drop_sandbox(&self) -> Result<(), String> {
        *self.dropped.lock().unwrap() = true;
        Ok(())
    }

    fn restore_sandbox(&self) -> Result<AutoRuns, String> {
        if *self.dropped.lock().unwrap() {
            self.auto.clone()?;
            *self.dropped.lock().unwrap() = false;
        }
        Ok(self.auto().unwrap_or_default())
    }

    fn set_network(&self, network: bool) {
        *self.network.lock().unwrap() = Some(network);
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
    store: Store,
    provider: Arc<FakeProvider>,
    bodies: Vec<RecordBody>,
    commands: Vec<String>,
    /// Where each command ran, in order.
    placed: Vec<Sandbox>,
    events: Vec<Event>,
}

fn turn(project: &Project, mode: PermissionMode, commands: &[&str], answers: Vec<Reply>) -> Ran {
    turn_with(
        project,
        mode,
        Ending::Interactive,
        commands,
        answers,
        &[],
        &|| {},
        Backend::default(),
    )
}

/// As [`turn`], ending as `ending` says, with `before` waiting for the
/// session as it starts, `started` run once the session has read its first
/// rules, and `backend` running the commands.
#[expect(
    clippy::too_many_arguments,
    reason = "each is a separate knob of one test turn"
)]
fn turn_with(
    project: &Project,
    mode: PermissionMode,
    ending: Ending,
    commands: &[&str],
    answers: Vec<Reply>,
    before: &[Command],
    started: &dyn Fn(),
    backend: Backend,
) -> Ran {
    // A command written as a JSON object is a call's whole arguments.
    let args: Vec<String> = commands
        .iter()
        .map(|command| {
            if command.starts_with('{') {
                (*command).to_owned()
            } else {
                serde_json::json!({ "command": command }).to_string()
            }
        })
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
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![fake::calls(&calls), reply("done")]));
    let ran = Arc::clone(&backend.ran);
    let placed = Arc::clone(&backend.placed);
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.mode = mode;
    setup.rules = project.files.load();
    setup.rule_files = Some(project.files.clone());
    setup.files = Some(Arc::new(FileTools::new(
        workspace(&project.scratch),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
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
            // A headless session asks no one.
            RecordBody::ApprovalRequested(requested) if ending == Ending::Interactive => {
                requested.op
            }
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
            Reply::Answer(answer) => Command::Answer {
                session: None,
                op,
                answer,
            },
            Reply::Always(rules) => Command::AnswerAlways {
                session: None,
                op,
                rules: rules.to_owned(),
            },
        };
        sender.try_send(command).unwrap();
    };
    let mut session = Session::start(writer(&store), setup, Box::new(sink)).unwrap();
    started();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(receiver, ending, CancellationToken::new())).unwrap();
    let commands = ran.lock().unwrap().clone();
    let placed = placed.lock().unwrap().clone();
    let events = events.lock().unwrap().clone();
    Ran {
        bodies: files::bodies_of(&store),
        store,
        provider,
        commands,
        placed,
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

    /// Whether each prompt asked to run outside the sandbox.
    fn outside_prompts(&self) -> Vec<bool> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::ApprovalRequested(requested) => Some(requested.outside_sandbox),
                _ => None,
            })
            .collect()
    }

    /// Where each command's intent says it runs.
    fn intended(&self) -> Vec<Option<Sandbox>> {
        self.bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::ToolIntent(intent) if intent.tool == "shell" => Some(intent.sandbox),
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
        PermissionMode::Read,
        PermissionMode::Ask,
        PermissionMode::Allow,
    ] {
        let ran = turn(&project, mode, &[], Vec::new());
        let requests = ran.provider.requests();
        assert!(
            requests[0].tools.iter().any(|tool| tool.name == "shell"),
            "{mode:?}"
        );
    }
}

#[test]
fn in_powershell_a_plain_command_is_decided_by_the_rules_and_the_tool_names_the_shell() {
    let project = Project::new(r#"allow = ["cargo test"]"#);
    for (shell, named) in [
        (Shell::PowerShell, "with PowerShell 7"),
        (Shell::WindowsPowerShell, "with Windows PowerShell 5.1"),
    ] {
        let backend = Backend {
            shell,
            ..Backend::default()
        };
        let ran = turn_with(
            &project,
            PermissionMode::Ask,
            Ending::Interactive,
            &[
                "Get-ChildItem src | sort Length",
                "CARGO.EXE test",
                "$x = 1",
                "rm build",
            ],
            vec![NO, NO],
            &[],
            &|| {},
            backend,
        );
        assert_eq!(
            ran.commands,
            ["Get-ChildItem src | sort Length", "CARGO.EXE test"]
        );
        assert_eq!(
            ran.prompts(),
            [Vec::<String>::new(), vec!["remove-item build".to_owned()]]
        );
        let requests = ran.provider.requests();
        let tool = requests[0].tools.iter().find(|tool| tool.name == "shell");
        assert!(tool.unwrap().description.contains(named), "{shell:?}");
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
    assert_eq!(ran.prompts(), [vec!["cargo build".to_owned()]]);
    assert_eq!(ran.commands, ["git status && ls src"]);
    let denied = ran.outcomes()[1];
    assert_eq!(
        (denied.status, denied.reason),
        (ToolStatus::Denied, Some(DenyReason::User))
    );
}

#[test]
fn a_chained_command_names_the_part_that_asks_and_headless_tells_the_model() {
    let project = Project::new(r#"allow = ["cargo test"]"#);
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Exec,
        &["cargo test && cargo clippy --all-targets"],
        Vec::new(),
        &[],
        &|| {},
        Backend::default(),
    );
    let why = "`cargo clippy --all-targets` needs approval; the rest of the command would run without asking.";
    let shown = ran.bodies.iter().find_map(|body| match body {
        RecordBody::ApprovalRequested(requested) => {
            Some((requested.display.as_str(), requested.reason.as_str()))
        }
        _ => None,
    });
    assert_eq!(
        shown,
        Some(("$ cargo test && cargo clippy --all-targets", why))
    );
    let refused = ran.outcomes()[0];
    assert_eq!(refused.reason, Some(DenyReason::User));
    assert!(refused.result.ends_with(why), "{}", refused.result);
    assert_eq!(ran.commands, Vec::<String>::new());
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
    assert_eq!(ran.prompts(), Vec::<Vec<String>>::new());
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
        Ending::Interactive,
        &["make all"],
        Vec::new(),
        &[],
        &|| {
            fs::write(&rules, "allow = [\"make\"]\n").unwrap();
        },
        Backend::default(),
    );
    assert_eq!(ran.commands, ["make all"]);
}

#[test]
fn a_rules_file_that_broke_since_still_allows_and_denies_as_last_read() {
    let project = Project::new("allow = [\"make\"]\ndeny = [\"cargo\"]\n");
    let rules = project.scratch.join("config/rules.toml");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &["make all", "cargo test"],
        vec![NO, NO],
        &[],
        &|| fs::write(&rules, "allow = [\n").unwrap(),
        Backend::default(),
    );
    assert_eq!(ran.commands, ["make all"]);
    assert_eq!(ran.prompts(), Vec::<Vec<String>>::new());
}

#[test]
fn read_mode_offers_no_always_and_refuses_one() {
    let project = Project::new("");
    let ran = turn(
        &project,
        PermissionMode::Read,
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
    let project = Project::new("allow = [\"cargo test\"]\nfetch = [\"example.com\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &[],
        Vec::new(),
        &[
            Command::SetMode(PermissionMode::Allow),
            Command::ShowPermissions,
        ],
        &|| {},
        Backend::default(),
    );
    let [shown] = ran.permissions()[..] else {
        panic!("{:?}", ran.permissions());
    };
    assert_eq!(shown.mode, PermissionMode::Allow);
    let listed: Vec<(Decision, &str, bool)> = shown
        .rules
        .iter()
        .map(|rule| (rule.decision, rule.rule.as_str(), rule.source.is_some()))
        .collect();
    assert!(
        listed[3].1.starts_with("git push, unless a rule allows it"),
        "{}",
        listed[3].1
    );
    assert!(
        listed[4].1.starts_with("git naming a program"),
        "{}",
        listed[4].1
    );
    assert_eq!(
        listed[5].1,
        format!(
            "web_fetch from {} documentation hosts, listed at https://openclank.ai/docs/tools",
            crate::permissions::DOCUMENTATION_HOSTS.len()
        )
    );
    assert_eq!(listed[6], (Decision::Allow, "cargo test", true));
    assert_eq!(
        listed[7],
        (Decision::Allow, "web_fetch from example.com", true)
    );
    assert!(
        shown.rules[7]
            .source
            .as_deref()
            .unwrap()
            .ends_with("rules.toml")
    );
    assert!(ran.bodies.iter().any(|body| matches!(
        body,
        RecordBody::Mode(set) if set.mode == PermissionMode::Allow
    )));
}

/// The one command `backend` runs, allowed by a rule: its intent and outcome.
fn ran_alone(backend: Backend) -> (Ran, ToolIntent, ToolOutcome) {
    let project = Project::new("allow = [\"make\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &["make"],
        Vec::new(),
        &[],
        &|| {},
        backend,
    );
    let intent = ran.bodies.iter().find_map(|body| match body {
        RecordBody::ToolIntent(intent) => Some(intent.clone()),
        _ => None,
    });
    let outcome = ran.outcomes()[0].clone();
    (ran, intent.unwrap(), outcome)
}

#[test]
fn a_command_reports_its_exit_status_then_its_output() {
    let (ran, intent, outcome) = ran_alone(Backend {
        output: b"warning: unused\nerror: failed\n".to_vec(),
        end: || Ok(Exit::Code(2)),
        ..Backend::default()
    });
    assert_eq!(intent.args["command"], "make");
    assert_eq!(
        (outcome.status, outcome.exit),
        (ToolStatus::Error, Some(Exit::Code(2)))
    );
    assert_eq!(
        outcome.result,
        "Exit code 2.\nwarning: unused\nerror: failed\n"
    );
    assert!(!ran.store.session_dir().join("output").exists());
    let (_, _, quiet) = ran_alone(Backend::default());
    assert_eq!(quiet.status, ToolStatus::Ok);
    assert_eq!(quiet.result, "Exit code 0. No output.");
}

#[test]
fn long_output_is_shown_cut_and_saved_whole_beside_the_records() {
    let whole = (0..20_000).fold(String::new(), |mut whole, n| {
        writeln!(whole, "line {n}").unwrap();
        whole
    });
    let (ran, _, outcome) = ran_alone(Backend {
        output: whole.clone().into_bytes(),
        ..Backend::default()
    });
    let shown = &outcome.result;
    let hint = format!(
        "Exit code 0. The whole output is saved; read_output with id {} reads any part of it.\nline 0\n",
        outcome.op
    );
    assert!(shown.starts_with(&hint), "{}", &shown[..120]);
    assert!(shown.ends_with("line 19999\n"));
    assert!(shown.contains(" bytes of output omitted]\n"));
    let saved = fs::read_to_string(
        ran.store
            .session_dir()
            .join("output")
            .join(format!("{}.txt", outcome.op)),
    )
    .unwrap();
    assert_eq!(saved, whole);
}

#[test]
fn output_past_what_is_saved_says_only_its_first_8_mb_is() {
    let (ran, _, outcome) = ran_alone(Backend {
        output: "x\n".repeat(4_200_000).into_bytes(),
        ..Backend::default()
    });
    let hint = format!(
        "Exit code 0. The first 8 MB of the output is saved; read_output with id {} reads any part of it.\n",
        outcome.op
    );
    assert!(
        outcome.result.starts_with(&hint),
        "{}",
        &outcome.result[..120]
    );
    let saved = ran
        .store
        .session_dir()
        .join("output")
        .join(format!("{}.txt", outcome.op));
    assert_eq!(fs::metadata(saved).unwrap().len(), 8 * 1024 * 1024);
}

#[test]
fn a_stopped_command_says_so_and_keeps_its_output() {
    let timed_out = format!(
        "The command reached its 120-second timeout and was stopped. Set timeout_s, at most {MAX_TIMEOUT_S}, for a longer run, or background for a command that doesn't end by itself."
    );
    for (end, status, heading) in [
        (
            (|| Err(Stopped::TimedOut.into())) as fn() -> Result<Exit, CommandError>,
            ToolStatus::Timeout,
            timed_out.as_str(),
        ),
        (
            || Err(Stopped::Cancelled.into()),
            ToolStatus::Cancelled,
            "The command was cancelled and stopped.",
        ),
    ] {
        let (_, _, outcome) = ran_alone(Backend {
            output: b"building\n".to_vec(),
            end,
            ..Backend::default()
        });
        assert_eq!((outcome.status, outcome.exit), (status, None));
        assert_eq!(outcome.result, format!("{heading}\nbuilding\n"));
    }
}

#[test]
fn a_command_whose_end_is_unconfirmed_warns_and_the_turn_goes_on() {
    let project = Project::new("allow = [\"make\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &["make", "make check"],
        Vec::new(),
        &[],
        &|| {},
        Backend {
            output: b"partial\n".to_vec(),
            end: || {
                Err(CommandError::Unconfirmed(
                    "the shell could not be waited for".to_owned(),
                ))
            },
            ..Backend::default()
        },
    );
    assert_eq!(ran.commands, ["make", "make check"]);
    let outcome = ran.outcomes()[0];
    assert_eq!((outcome.status, outcome.exit), (ToolStatus::Error, None));
    assert_eq!(
        outcome.result,
        "The command's end could not be confirmed (the shell could not be waited for); a process it started may still be running.\npartial\n"
    );
}

#[test]
fn a_command_that_was_not_run_shows_the_reason_as_the_adapter_words_it() {
    let (_, _, outcome) = ran_alone(Backend {
        end: || Err(CommandError::NotRun("Not run: because.".to_owned())),
        ..Backend::default()
    });
    assert_eq!((outcome.status, outcome.exit), (ToolStatus::Error, None));
    assert_eq!(outcome.result, "Not run: because. No output.");
}

#[test]
fn read_output_returns_any_part_of_a_saved_output_without_asking() {
    let store = Store::new();
    let writer = writer(&store);
    writer
        .save_output(Seq(7), "first\nsecond\nthird\n")
        .unwrap();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[
            ("a", "read_output", r#"{"id":7,"offset":2,"limit":1}"#),
            ("b", "read_output", r#"{"id":99}"#),
        ]),
        reply("done"),
    ]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    let project = Project::new("");
    setup.files = Some(Arc::new(FileTools::new(
        workspace(&project.scratch),
        None,
        &crate::permissions::Exclusions::default(),
        Arc::default(),
    )));
    setup.shell = Some(Arc::new(Backend::default()));
    let (sender, commands) = mpsc::channel(8);
    let sink = move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            match appended.record.body {
                RecordBody::ApprovalRequested(_) => panic!("an unexpected prompt"),
                RecordBody::TurnFinished(_) => sender.try_send(Command::Quit).unwrap(),
                _ => {}
            }
        }
    };
    let mut session = Session::start(writer, setup, Box::new(sink)).unwrap();
    session.submit("go".to_owned(), InputSource::Tui).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let outcomes: Vec<(ToolStatus, String)> = files::bodies_of(&store)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some((outcome.status, outcome.result)),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes[0].0, ToolStatus::Ok);
    assert!(
        outcomes[0].1.contains("second") && !outcomes[0].1.contains("third"),
        "{}",
        outcomes[0].1
    );
    assert_eq!(outcomes[1].0, ToolStatus::Error);
    assert_eq!(
        outcomes[1].1,
        "No output is saved for id 99: only a command or MCP tool whose result was cut, or a background command that printed something, has one."
    );
}

const YES: Reply = Reply::Answer(PromptAnswer::Yes);

/// A call that asks auto to run `command` outside the sandbox.
fn outside(command: &str) -> String {
    serde_json::json!({ "command": command, "outside_sandbox": true }).to_string()
}

#[test]
fn auto_sandboxes_what_it_does_not_ask_about_and_runs_what_you_approve_as_you() {
    use Sandbox::{Outside, Sandboxed};
    let project = Project::new("allow = [\"npm install\"]\n");
    let (install, deploy, wipe) = (
        outside("npm install"),
        outside("make deploy"),
        outside("rm -rf /"),
    );
    let ran = turn(
        &project,
        PermissionMode::Auto,
        &["cargo test", "git push", &install, &deploy, &wipe],
        vec![YES, YES],
    );
    assert_eq!(
        ran.commands,
        ["cargo test", "git push", "npm install", "make deploy"]
    );
    assert_eq!(ran.placed, [Sandboxed, Outside, Outside, Outside]);
    assert_eq!(
        ran.intended(),
        [Some(Sandboxed), Some(Outside), Some(Outside), Some(Outside)]
    );
    // Approved, `git push` runs outside as `make deploy` does, so both
    // prompts say so; the allow rule takes `npm install` out unasked.
    assert_eq!(ran.outside_prompts(), [true, true]);
    assert_eq!(ran.outcomes()[4].status, ToolStatus::Denied);
}

#[test]
fn a_prompt_without_an_active_sandbox_doesnt_say_it_leaves_one() {
    let project = Project::new("ask = [\"make\"]\n");
    for (mode, auto) in [
        (PermissionMode::Ask, AutoRuns::Sandboxed),
        (PermissionMode::Allow, AutoRuns::Sandboxed),
        (PermissionMode::Auto, AutoRuns::Unsandboxed),
    ] {
        let ran = turn_with(
            &project,
            mode,
            Ending::Interactive,
            &["make check", &outside("make deploy")],
            vec![YES, YES],
            &[],
            &|| {},
            Backend {
                auto: Ok(auto),
                ..Backend::default()
            },
        );
        assert_eq!(ran.outside_prompts(), [false, false], "{mode:?}");
    }
}

#[test]
fn turning_the_network_on_or_off_reaches_the_next_sandboxed_command() {
    let project = Project::new("");
    for (starts, network, placed) in [
        (AutoRuns::Sandboxed, true, Sandbox::SandboxedWithNetwork),
        (AutoRuns::SandboxedWithNetwork, false, Sandbox::Sandboxed),
        (AutoRuns::Unsandboxed, true, Sandbox::Outside),
    ] {
        let ran = turn_with(
            &project,
            PermissionMode::Auto,
            Ending::Interactive,
            &["cargo test"],
            Vec::new(),
            &[Command::SetNetwork(network)],
            &|| {},
            Backend {
                auto: Ok(starts),
                ..Backend::default()
            },
        );
        assert_eq!(ran.placed, [placed], "{starts:?}");
    }
}

#[test]
fn an_allow_rule_removes_only_the_prompt_and_a_no_runs_nothing() {
    let project = Project::new("ask = [\"make\"]\nallow = [\"cargo test\"]\n");
    let ran = turn(
        &project,
        PermissionMode::Auto,
        &["cargo test", "make check"],
        vec![NO],
    );
    assert_eq!(ran.commands, ["cargo test"]);
    assert_eq!(ran.placed, [Sandbox::Sandboxed]);
}

#[test]
fn an_ask_ruled_command_runs_outside_on_yes() {
    let project = Project::new("ask = [\"make\"]\n");
    let ran = turn(&project, PermissionMode::Auto, &["make check"], vec![YES]);
    assert_eq!(ran.commands, ["make check"]);
    assert_eq!(ran.placed, [Sandbox::Outside]);
}

#[test]
fn only_your_allow_rule_lets_a_command_leave_the_sandbox_unasked() {
    let project = Project::new("allow = [\"npm install\"]\n");
    // None of these runs a program your rules name, but each starts a
    // shell outside, which a sandboxed command could have replaced.
    let calls = ["ls", "cargo --version", "# nothing", "CI=1"].map(outside);
    let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
    let ran = turn(&project, PermissionMode::Auto, &calls, vec![NO; 4]);
    assert_eq!(ran.commands, Vec::<String>::new());
    assert_eq!(ran.outside_prompts(), [true; 4]);
}

#[test]
fn a_read_only_filter_leaves_the_sandbox_unasked_beside_your_allowed_command() {
    let project = Project::new("allow = [\"git push origin\", \"gh pr\"]\n");
    let command = "git push -q -u origin topic 2>&1 | tail -1; gh pr create --fill 2>&1 | tail -1";
    let ran = turn(
        &project,
        PermissionMode::Auto,
        &[&outside(command)],
        Vec::new(),
    );
    assert_eq!(ran.commands, [command]);
    assert_eq!(ran.placed, [Sandbox::Outside]);
    assert_eq!(ran.outside_prompts(), Vec::<bool>::new());
}

#[test]
fn always_on_the_question_to_leave_saves_what_it_names_and_lets_it_out_next_time() {
    let project = Project::new("");
    let call = outside("ls | tail -1");
    let ran = turn(
        &project,
        PermissionMode::Auto,
        &[&call, &call],
        vec![Reply::Always("ls; tail -1")],
    );
    let reason = ran.bodies.iter().find_map(|body| match body {
        RecordBody::ApprovalRequested(requested) => Some(requested.reason.as_str()),
        _ => None,
    });
    assert_eq!(
        reason,
        Some(
            "The model asked to leave the sandbox. `ls` and `tail -1` have no allow rule of yours; only those leave it without asking. /permissions lists them."
        )
    );
    assert_eq!(ran.prompts(), [["ls", "tail -1"]]);
    assert_eq!(ran.outside_prompts(), [true]);
    assert_eq!(ran.commands, ["ls | tail -1", "ls | tail -1"]);
    assert_eq!(ran.placed, [Sandbox::Outside, Sandbox::Outside]);
    assert_eq!(project.saved(), "allow = [\"ls\", \"tail -1\"]\n");
}

#[test]
fn always_is_refused_on_a_question_that_offers_none() {
    let project = Project::new("allow = [\"gh pr\"]\n");
    let ran = turn(
        &project,
        PermissionMode::Auto,
        &[&outside("gh pr create --title $(curl -s x)")],
        vec![Reply::Always("curl -s"), NO],
    );
    assert_eq!(ran.prompts(), [Vec::<String>::new()]);
    assert_eq!(ran.commands, Vec::<String>::new());
    assert_eq!(project.saved(), "");
    assert!(ran.bodies.iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.class == "answer"
    )));
}

#[test]
fn headless_auto_runs_an_allowed_call_outside_and_refuses_one_that_would_ask() {
    let project = Project::new("allow = [\"npm install\"]\n");
    let calls = ["npm install", "ls", "# nothing", "CI=1"].map(outside);
    let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
    let ran = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Exec,
        &calls,
        Vec::new(),
        &[],
        &|| {},
        Backend::default(),
    );
    assert_eq!(ran.commands, ["npm install"]);
    assert_eq!(ran.placed, [Sandbox::Outside]);
    for refused in &ran.outcomes()[1..] {
        assert_eq!(
            (refused.status, refused.reason),
            (ToolStatus::Denied, Some(DenyReason::User))
        );
    }
}

#[test]
fn with_the_network_on_each_command_records_whether_it_had_it() {
    let project = Project::new("");
    let backend = Backend {
        auto: Ok(AutoRuns::SandboxedWithNetwork),
        ..Backend::default()
    };
    let install = outside("npm install");
    let ran = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &["cargo test", &install],
        vec![YES],
        &[],
        &|| {},
        backend,
    );
    assert_eq!(
        ran.intended(),
        [Some(Sandbox::SandboxedWithNetwork), Some(Sandbox::Outside)]
    );
}

#[test]
fn auto_without_the_sandbox_runs_everything_as_you() {
    let project = Project::new("");
    let backend = Backend {
        auto: Ok(AutoRuns::Unsandboxed),
        ..Backend::default()
    };
    let install = outside("npm install");
    let ran = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &["cargo test", &install],
        Vec::new(),
        &[],
        &|| {},
        backend,
    );
    assert_eq!(ran.placed, [Sandbox::Outside, Sandbox::Outside]);
    assert_eq!(ran.outside_prompts(), Vec::<bool>::new());
}

#[test]
fn a_switch_to_auto_is_refused_with_why_it_cannot_start_and_taken_when_it_can() {
    let project = Project::new("");
    let refusing = Backend {
        auto: Err("sandbox unavailable: bubblewrap isn't installed".to_owned()),
        ..Backend::default()
    };
    for (backend, entered) in [(refusing, false), (Backend::default(), true)] {
        let ran = turn_with(
            &project,
            PermissionMode::Ask,
            Ending::Interactive,
            &[],
            Vec::new(),
            &[Command::SetMode(PermissionMode::Auto)],
            &|| {},
            backend,
        );
        let switched = ran
            .bodies
            .iter()
            .any(|body| matches!(body, RecordBody::Mode(set) if set.mode == PermissionMode::Auto));
        assert_eq!(switched, entered);
        let refused = ran.bodies.iter().any(|body| {
            matches!(body, RecordBody::Error(error) if error.class == "mode" && error.message == "sandbox unavailable: bubblewrap isn't installed")
        });
        assert_eq!(refused, !entered);
    }
}

#[test]
fn the_switch_without_the_sandbox_records_auto_alone_and_runs_every_command_as_you() {
    let project = Project::new("");
    let backend = Backend::default();
    let dropped = Arc::clone(&backend.dropped);
    let install = outside("npm install");
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &["cargo test", &install],
        Vec::new(),
        &[Command::AutoWithoutSandbox],
        &|| {},
        backend,
    );
    assert!(*dropped.lock().unwrap());
    assert_eq!(ran.placed, [Sandbox::Outside, Sandbox::Outside]);
    assert_eq!(ran.outside_prompts(), Vec::<bool>::new());
    // The interface hears the sandbox is off before the mode it's off in,
    // and the record holds the mode alone, so nothing resumes it.
    let off = ran
        .events
        .iter()
        .position(|event| event.kind == EventKind::AutoRuns(AutoRuns::Unsandboxed))
        .unwrap();
    let modes: Vec<(usize, serde_json::Value)> = ran
        .events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match &event.kind {
            EventKind::Record(appended) if matches!(appended.record.body, RecordBody::Mode(_)) => {
                Some((index, serde_json::from_str(&appended.line).unwrap()))
            }
            _ => None,
        })
        .collect();
    let (switched, line) = modes.last().unwrap();
    assert!(off < *switched);
    let mut keys: Vec<&str> = line
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["at", "mode", "seq", "session", "type"]);
    assert_eq!(line["mode"], "auto");
}

#[test]
fn a_switch_in_the_sandbox_turns_it_back_on_before_the_mode_is_recorded() {
    let project = Project::new("");
    let ran = turn_with(
        &project,
        PermissionMode::Read,
        Ending::Interactive,
        &["cargo test"],
        Vec::new(),
        &[
            Command::AutoWithoutSandbox,
            Command::SetModeInSandbox(PermissionMode::Ask),
            Command::SetMode(PermissionMode::Auto),
        ],
        &|| {},
        Backend::default(),
    );
    assert_eq!(ran.placed, [Sandbox::Sandboxed]);
    let switches: Vec<String> = ran
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::AutoRuns(runs) => Some(format!("{runs:?}")),
            EventKind::Record(appended) => match &appended.record.body {
                RecordBody::Mode(set) => Some(format!("{:?}", set.mode)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        switches,
        ["Read", "Unsandboxed", "Auto", "Sandboxed", "Ask", "Auto"]
    );
}

#[test]
fn a_sandbox_that_cannot_start_stays_off_and_said_so_whatever_the_switch() {
    let project = Project::new("");
    for (mode, recorded) in [
        (PermissionMode::Auto, &["Read", "Auto"][..]),
        (PermissionMode::Ask, &["Read", "Auto", "Ask"]),
    ] {
        let backend = Backend {
            auto: Err("sandbox unavailable".to_owned()),
            ..Backend::default()
        };
        let dropped = Arc::clone(&backend.dropped);
        let ran = turn_with(
            &project,
            PermissionMode::Read,
            Ending::Interactive,
            &[],
            Vec::new(),
            &[Command::AutoWithoutSandbox, Command::SetModeInSandbox(mode)],
            &|| {},
            backend,
        );
        assert!(*dropped.lock().unwrap(), "{mode:?}");
        let said: Vec<_> = ran
            .events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::AutoRuns(runs) => Some(runs),
                _ => None,
            })
            .collect();
        assert_eq!(said, [AutoRuns::Unsandboxed], "{mode:?}");
        let modes: Vec<String> = ran
            .bodies
            .iter()
            .filter_map(|body| match body {
                RecordBody::Mode(set) => Some(format!("{:?}", set.mode)),
                _ => None,
            })
            .collect();
        assert_eq!(modes, recorded);
        let refused = ran.bodies.iter().any(|body| {
            matches!(body, RecordBody::Error(error) if error.class == "mode" && error.message == "sandbox unavailable")
        });
        assert_eq!(refused, mode == PermissionMode::Auto);
    }
}

#[test]
fn auto_that_cannot_say_how_it_runs_denies_the_command_and_says_why() {
    let project = Project::new("allow = [\"make\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &["cargo test", "make"],
        Vec::new(),
        &[],
        &|| {},
        Backend {
            auto: Err("sandbox unavailable".to_owned()),
            ..Backend::default()
        },
    );
    assert_eq!(ran.commands, Vec::<String>::new());
    assert_eq!(ran.prompts().len(), 0);
    let denied: Vec<_> = ran
        .outcomes()
        .iter()
        .map(|outcome| (outcome.status, outcome.result.clone()))
        .collect();
    assert_eq!(denied.len(), 2);
    for (status, said) in denied {
        assert_eq!(status, ToolStatus::Denied);
        assert!(said.contains("sandbox unavailable"), "{said}");
    }
}

#[test]
fn text_naming_the_switch_is_input_for_the_model_and_leaves_the_sandbox_on() {
    let project = Project::new("");
    let backend = Backend::default();
    let dropped = Arc::clone(&backend.dropped);
    let text = "/permissions auto --no-sandbox";
    let ran = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Exec,
        &[],
        Vec::new(),
        &[Command::Submit(crate::frontend::Submission {
            text: text.to_owned(),
            source: InputSource::ExecArg,
        })],
        &|| {},
        backend,
    );
    assert!(!*dropped.lock().unwrap());
    assert!(
        !ran.events
            .iter()
            .any(|event| event.kind == EventKind::AutoRuns(AutoRuns::Unsandboxed))
    );
    assert!(
        ran.bodies
            .iter()
            .any(|body| matches!(body, RecordBody::UserInput(input) if input.text == text))
    );
    assert!(
        !ran.bodies
            .iter()
            .any(|body| matches!(body, RecordBody::Mode(set) if set.mode == PermissionMode::Auto))
    );
}

#[test]
fn after_the_switch_the_rules_and_the_asks_hold_as_under_the_flag() {
    let project = Project::new("deny = [\"make deploy\"]\nask = [\"make check\"]\n");
    let commands = [
        "make deploy",
        "rm -rf /",
        "git push origin main",
        "make check",
        "cat .env",
    ];
    let flag = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &commands,
        vec![NO; 3],
        &[],
        &|| {},
        Backend {
            auto: Ok(AutoRuns::Unsandboxed),
            ..Backend::default()
        },
    );
    let switched = turn_with(
        &project,
        PermissionMode::Ask,
        Ending::Interactive,
        &commands,
        vec![NO; 3],
        &[Command::AutoWithoutSandbox],
        &|| {},
        Backend::default(),
    );
    for ran in [&flag, &switched] {
        assert_eq!(ran.commands, Vec::<String>::new());
        assert_eq!(ran.prompts().len(), 3);
        let denied: Vec<_> = ran
            .outcomes()
            .iter()
            .map(|outcome| (outcome.status, outcome.reason))
            .collect();
        assert_eq!(
            denied[..2],
            [(ToolStatus::Denied, Some(DenyReason::Rule)); 2]
        );
    }
}

#[test]
fn a_sandboxed_command_that_fails_says_it_ran_in_the_sandbox() {
    let project = Project::new("");
    let failing = || Backend {
        end: || Ok(Exit::Code(1)),
        ..Backend::default()
    };
    let sandboxed = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &["cargo test"],
        Vec::new(),
        &[],
        &|| {},
        failing(),
    );
    assert_eq!(
        sandboxed.outcomes()[0].result,
        "Exit code 1. It ran in the sandbox. No output."
    );
    let outside = turn_with(
        &project,
        PermissionMode::Allow,
        Ending::Interactive,
        &["ls"],
        Vec::new(),
        &[],
        &|| {},
        failing(),
    );
    assert_eq!(outside.outcomes()[0].result, "Exit code 1. No output.");
}

#[test]
fn an_autonomy_switch_turned_on_is_written_to_your_rules_and_listed_on() {
    use crate::permissions::Autonomy;

    let project = Project::new("allow = [\"cargo test\"]\n");
    let ran = turn_with(
        &project,
        PermissionMode::Auto,
        Ending::Interactive,
        &[],
        Vec::new(),
        &[Command::SetAutonomy {
            switch: Autonomy::PushOrigin,
            on: true,
        }],
        &|| {},
        Backend::default(),
    );
    let [shown] = ran.permissions()[..] else {
        panic!("{:?}", ran.permissions());
    };
    assert!(
        shown.switches.contains(&(Autonomy::PushOrigin, true)),
        "{:?}",
        shown.switches
    );
    assert!(
        shown.switches.contains(&(Autonomy::Git, false)),
        "{:?}",
        shown.switches
    );
    let global = fs::read_to_string(project.files.global().unwrap()).unwrap();
    assert!(global.contains("\"cargo test\""), "kept: {global}");
    assert!(global.contains("\"git push origin\""), "{global}");
    assert!(project.saved().is_empty(), "not the project's file");
}
