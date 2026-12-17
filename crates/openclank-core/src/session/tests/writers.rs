//! Writers in their own checkouts: in a Git repository with a commit, an
//! agent that can edit runs in the background in a worktree of its own,
//! from the last commit, and its report names what it changed there.

use std::fs;
use std::path::Path;
use std::process::Command as Process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::delegate::{Delegation, delegating};
use super::*;
use crate::frontend::{Command, PromptAnswer};
use crate::record::{AgentReport, ToolOutcome};

/// Runs `git` in `dir` as a test sets a repository up.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Process::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A session over a scratch repository with a commit, in `mode`, whose
/// agents run on their own model answering with `agents`.
fn writing(
    responses: Vec<Vec<Scripted>>,
    agents: Vec<Vec<Scripted>>,
    mode: PermissionMode,
) -> (Delegation, Arc<FakeProvider>) {
    let agents = Arc::new(FakeProvider::new(agents));
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(&agents))],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let d = Delegation::with(&[], responses, mode, None, models, roles);
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    (d, agents)
}

fn writing_file(id: &str, path: &str) -> Vec<Scripted> {
    let args = json!({ "path": path, "content": "made\n" }).to_string();
    calls(&[(id, "write", &args)])
}

fn reports(records: &[Record]) -> Vec<AgentReport> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::AgentReport(report) => Some(report.clone()),
            _ => None,
        })
        .collect()
}

fn outcomes(records: &[Record]) -> Vec<ToolOutcome> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn two_writers_finish_separate_tasks_in_their_own_checkouts_without_touching_your_folder() {
    let args = json!({ "agent": "worker", "task": "Make a file." }).to_string();
    let (mut d, _) = writing(
        vec![
            calls(&[("d1", "delegate", &args), ("d2", "delegate", &args)]),
            reply("Waiting."),
        ],
        vec![
            writing_file("w1", "a.txt"),
            writing_file("w2", "b.txt"),
            reply("Made a.txt."),
            reply("Made b.txt."),
        ],
        PermissionMode::AutoEdit,
    );
    fs::write(d.root.join("repo/AGENTS.md"), "Changed, not committed.\n").unwrap();
    d.say("Make two files.");
    let started = outcomes(&d.records().0);
    assert!(
        started[0]
            .result
            .starts_with("Started worker-1 in the background, in its own checkout at "),
        "{}",
        started[0].result
    );
    assert!(
        started[0]
            .result
            .contains("The 1 uncommitted change in the user's folder isn't there.")
    );
    d.finish_agents();
    let repo = d.root.join("repo");
    assert!(!repo.join("a.txt").exists() && !repo.join("b.txt").exists());
    let mut changed: Vec<Vec<String>> = reports(&d.records().0)
        .into_iter()
        .map(|report| report.files)
        .collect();
    changed.sort();
    assert_eq!(changed, [["a.txt"], ["b.txt"]]);
    let worktrees = fs::read_dir(repo.join(".openclank/worktrees"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("worker-"))
        .count();
    assert_eq!(worktrees, 2);
    // Your folder's status shows only your own change.
    assert_eq!(git(&repo, &["status", "--porcelain"]), " M AGENTS.md\n");
}

#[test]
fn in_exec_the_model_is_told_to_copy_a_writers_changes_in_and_the_last_line_names_continue() {
    let args = json!({ "agent": "worker", "task": "Make a file." }).to_string();
    let run = |ending: Ending| {
        let (mut d, _) = writing(
            vec![calls(&[("d1", "delegate", &args)]), reply("Waiting.")],
            vec![writing_file("w1", "a.txt"), reply("Made a.txt.")],
            PermissionMode::AutoEdit,
        );
        d.session.ending = ending;
        d.say("Make a file.");
        d.finish_agents();
        let started = outcomes(&d.records().0)[0].result.clone();
        let report = reports(&d.records().0)[0].text.clone();
        (started, report, d.session.checkouts_left())
    };
    let copy = "Nobody can apply them in this run, so copy them into the user's folder yourself with `cp`, writing out every path; where `cp` isn't allowed, as on Windows, use `write`.";
    let (started, report, left) = run(Ending::Exec);
    assert!(
        started.contains(&format!("Its changes stay there. {copy}")),
        "{started}"
    );
    assert!(!started.contains("until the user"), "{started}");
    assert!(
        report.ends_with(&format!(
            "a.txt. {copy} A copy refused only for how it is written may be redone."
        )),
        "{report}"
    );
    assert!(
        left[0].ends_with(": openclank --continue, then /tasks, applies or discards them."),
        "{left:?}"
    );
    let (started, report, left) = run(Ending::Interactive);
    assert!(
        started.contains("Its changes stay there until the user applies them."),
        "{started}"
    );
    assert!(!report.contains(copy), "{report}");
    assert!(
        left[0].ends_with(": /tasks applies or discards them."),
        "{left:?}"
    );
}

#[test]
fn a_writer_searches_its_own_checkout_and_your_searches_stay_out_of_it() {
    let searches = [
        ("s1", "glob", r#"{"pattern":"**/AGENTS.md"}"#),
        ("s2", "grep", r#"{"pattern":"Run the tests"}"#),
        ("s3", "list", r#"{"path":"."}"#),
    ];
    let (mut d, _) = writing(
        vec![
            delegating("worker", "Look, then make a file."),
            reply("Waiting."),
            calls(&[("y1", "glob", r#"{"pattern":"**/*.{md,txt}"}"#)]),
            reply("Found it."),
        ],
        vec![
            calls(&searches),
            writing_file("w1", "a.txt"),
            reply("Made it."),
        ],
        PermissionMode::AutoEdit,
    );
    d.say("Go.");
    d.finish_agents();
    let found: Vec<String> = outcomes(&d.records().1)
        .into_iter()
        .take(3)
        .map(|outcome| outcome.result)
        .collect();
    assert_eq!(found.len(), 3);
    for result in &found {
        assert!(result.contains("AGENTS.md"), "{result}");
    }
    let repo = d.root.join("repo");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    // The checkout, with its own AGENTS.md and a.txt, is still there.
    d.say("Search.");
    let yours = outcomes(&d.records().0).pop().unwrap().result;
    assert_eq!(yours.trim(), "AGENTS.md");
}

#[test]
fn a_writer_that_changed_nothing_leaves_no_checkout_or_branch() {
    let (mut d, _) = writing(
        vec![delegating("worker", "Look, then stop."), reply("Waiting.")],
        vec![reply("Nothing to do.")],
        PermissionMode::AutoEdit,
    );
    d.say("Go.");
    d.finish_agents();
    let started = &outcomes(&d.records().0)[0];
    assert!(
        started.result.starts_with("Started worker-1"),
        "{}",
        started.result
    );
    let reported = reports(&d.records().0);
    assert_eq!(reported[0].files, Vec::<String>::new());
    assert!(
        reported[0]
            .text
            .ends_with("It changed no files, so its checkout was removed."),
        "{}",
        reported[0].text
    );
    let repo = d.root.join("repo");
    assert_eq!(git(&repo, &["branch", "--list", "openclank/*"]), "");
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn yes_for_the_session_to_your_edit_through_a_real_approval_lets_a_running_writers_next_edit_pass()
{
    let gate = Arc::new(AtomicBool::new(false));
    let mut waiting = vec![Scripted::Gate(Arc::clone(&gate))];
    waiting.extend(calls(&[("g1", "glob", r#"{"pattern":"*.md"}"#)]));
    let (d, _) = writing(
        vec![
            delegating("worker", "Make a file."),
            writing_file("m1", "mine.txt"),
            reply("Done."),
        ],
        vec![waiting, writing_file("w1", "theirs.txt"), reply("Made it.")],
        PermissionMode::Ask,
    );
    let Delegation { store, session, .. } = d;
    let id = session.writer.session();
    let (sender, commands) = mpsc::channel(8);
    let answering = sender.clone();
    let opened = Arc::clone(&gate);
    // Your own edit's prompt is answered "yes for this session"; then the
    // writer goes on. A prompt of the writer's would get no answer.
    *session.events.lock().unwrap() = Box::new(move |event: Event| {
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        match &appended.record.body {
            RecordBody::ApprovalRequested(requested) if event.session == id => {
                answering
                    .try_send(Command::Answer {
                        session: None,
                        op: requested.op,
                        answer: PromptAnswer::ForSession,
                    })
                    .unwrap();
            }
            RecordBody::ApprovalAnswered(_) if event.session == id => {
                opened.store(true, Ordering::SeqCst);
            }
            // The writer asking, or ending, ends the session.
            RecordBody::ApprovalRequested(_) | RecordBody::AgentReport(_) => {
                answering.try_send(Command::Quit).ok();
            }
            _ => {}
        }
    });
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "Make two files.".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    drop(sender);
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let parent = crate::record::read(&store.0, id).unwrap();
    let (child, checkout) = parent
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => {
                Some((delegated.child, delegated.checkout.clone().unwrap()))
            }
            _ => None,
        })
        .unwrap();
    let records = crate::record::read(&store.0, child).unwrap();
    assert!(
        !records
            .iter()
            .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_))),
        "the writer's edit asked"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&checkout.path).join("theirs.txt")).unwrap(),
        "made\n"
    );
}

/// As [`writing`], with `backend` running the commands.
fn writing_with(
    responses: Vec<Vec<Scripted>>,
    agents: Vec<Vec<Scripted>>,
    mode: PermissionMode,
    backend: shell::Backend,
) -> Delegation {
    let agents = Arc::new(FakeProvider::new(agents));
    let models = FakeModels {
        models: vec![("agents".to_owned(), agents)],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let d = Delegation::with(&[], responses, mode, Some(backend), models, roles);
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    d
}

#[test]
fn in_full_auto_a_writer_whose_own_sandbox_fails_doesnt_start_and_leaves_no_checkout() {
    let mut backend = shell::Backend::default();
    backend.checkout_full_auto = Some(Err("the sandbox failed here".to_owned()));
    let mut d = writing_with(
        vec![delegating("worker", "Make a file."), reply("It couldn't.")],
        vec![writing_file("w1", "a.txt")],
        PermissionMode::FullAuto,
        backend,
    );
    d.say("Make a file.");
    let refused = &outcomes(&d.records().0)[0];
    assert_eq!(refused.status, crate::record::ToolStatus::Error);
    assert!(
        refused
            .result
            .contains("can't get its own checkout: the sandbox failed here"),
        "{}",
        refused.result
    );
    assert_eq!(d.session.running(), 0);
    let repo = d.root.join("repo");
    assert_eq!(git(&repo, &["branch", "--list", "openclank/*"]), "");
    assert!(!repo.join("a.txt").exists());
}

#[test]
fn a_writer_whose_checkout_git_can_t_make_fails_the_call_and_never_runs_in_your_folder() {
    let (mut d, agents) = writing(
        vec![delegating("worker", "Make a file."), reply("It couldn't.")],
        // Spare answers, so a writer run in your folder shows below.
        vec![writing_file("w1", "a.txt"), reply("Made it.")],
        PermissionMode::AutoEdit,
    );
    let repo = d.root.join("repo");
    git(&repo, &["config", "core.repositoryformatversion", "99"]);
    d.say("Make a file.");
    let refused = &outcomes(&d.records().0)[0];
    assert!(
        refused.result.contains("can't get its own checkout"),
        "{}",
        refused.result
    );
    assert_eq!(agents.requests().len(), 0);
    assert!(!repo.join("a.txt").exists());
}

#[test]
fn after_a_crash_resume_tells_the_model_where_a_writers_changes_are() {
    let (mut d, _) = writing(
        vec![delegating("worker", "Make a file."), reply("Waiting.")],
        vec![writing_file("w1", "a.txt"), vec![Scripted::Silent]],
        PermissionMode::AutoEdit,
    );
    d.say("Make a file.");
    // Polled until the writer has written and waits on its next request.
    let deadline = Instant::now() + Duration::from_secs(5);
    let checkout = d
        .records()
        .0
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => delegated.checkout.clone(),
            _ => None,
        })
        .unwrap();
    let made = Path::new(&checkout.path).join("a.txt");
    block_on(std::future::poll_fn(|cx| {
        d.session.poll_background(cx);
        if made.exists() || Instant::now() > deadline {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }));
    let id = d.session.writer.session();
    let Delegation { store, session, .. } = d;
    drop(session);
    let opened = crate::record::open(&store.0, id, Arc::new(Redactor::new())).unwrap();
    let provider = Arc::new(FakeProvider::new(vec![reply("Noted.")]));
    let mut resumed = Session::resume(
        opened,
        setup(Arc::clone(&provider), &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap();
    resumed.submit("And?".to_owned(), InputSource::Tui).unwrap();
    block_on(resumed.run_turn(&CancellationToken::new())).unwrap();
    // The messages' own text, so a path reads as written on every platform.
    let told: String = provider.requests()[0]
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        told.contains(&format!(
            "Its changes are in its checkout at {} on branch {}, not in the user's folder yet: a.txt.",
            checkout.path, checkout.branch
        )),
        "{told}"
    );
}

#[test]
fn a_secret_your_configuration_excludes_stays_excluded_in_a_writers_checkout() {
    let read = calls(&[("r1", "read", r#"{"path":"conf/prod.json"}"#)]);
    // A change of its own keeps the checkout after it ends.
    let agents = Arc::new(FakeProvider::new(vec![
        read,
        writing_file("w1", "notes.txt"),
        reply("Read it."),
    ]));
    let models = FakeModels {
        models: vec![("agents".to_owned(), Arc::clone(&agents))],
        ..FakeModels::default()
    };
    let roles = Roles {
        agents: Some("fake/agents".parse().unwrap()),
        ..Roles::default()
    };
    let mut d = Delegation::with(
        &[
            (
                "repo/.openclank/config.toml",
                "exclude = [\"/conf/prod.json\"]\n",
            ),
            ("repo/.gitignore", "conf/prod.json\n"),
            ("repo/.worktreeinclude", "conf/prod.json\n"),
            ("repo/conf/prod.json", "{\"key\": \"production\"}\n"),
        ],
        vec![delegating("worker", "Read the config."), reply("Waiting.")],
        PermissionMode::AutoEdit,
        None,
        models,
        roles,
    );
    let repo = d.root.join("repo");
    fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    d.say("Read the config.");
    d.finish_agents();
    let started = &outcomes(&d.records().0)[0];
    assert!(
        started.result.starts_with("Started worker-1"),
        "{}",
        started.result
    );
    let checkout = d
        .records()
        .0
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Delegated(delegated) => delegated.checkout.clone(),
            _ => None,
        })
        .unwrap();
    // Copied in, and still excluded there.
    assert!(Path::new(&checkout.path).join("conf/prod.json").exists());
    let records = crate::record::read(
        &d.store.0,
        d.records().1.first().map(|record| record.session).unwrap(),
    )
    .unwrap();
    let read = &outcomes(&records)[0];
    assert_ne!(
        read.status,
        crate::record::ToolStatus::Ok,
        "{}",
        read.result
    );
    assert!(!read.result.contains("production"), "{}", read.result);
}

#[test]
fn a_writers_hooks_run_in_its_own_checkout_and_name_the_agent() {
    use super::hooks::{Runner, hook};
    use crate::hooks::{HookRunner, Hooks};
    let args = json!({ "agent": "worker", "task": "Make a file." }).to_string();
    let (mut d, _) = writing(
        vec![calls(&[("d1", "delegate", &args)]), reply("Waiting.")],
        vec![writing_file("w1", "a.txt"), reply("Made a.txt.")],
        PermissionMode::AutoEdit,
    );
    let runner = Arc::new(Runner::default());
    d.session.hooks = Arc::new(Hooks {
        pre_tool_use: vec![hook()],
        ..Hooks::default()
    });
    d.session.hook_runner = Some(Arc::clone(&runner) as Arc<dyn HookRunner>);
    d.say("Make a file.");
    d.finish_agents();
    let inputs = runner.inputs.lock().unwrap();
    let agent = inputs
        .iter()
        .find(|input| input["agent_type"] == "worker")
        .unwrap();
    let folder = agent["folder"].as_str().unwrap();
    assert!(folder.contains("worktrees"), "{folder}");
    assert_eq!(agent["cwd"], agent["folder"]);
}
