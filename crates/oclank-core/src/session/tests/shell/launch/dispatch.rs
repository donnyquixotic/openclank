//! Ordinary provider steps exercise shell admission without the approved-command fixture route.

use super::*;
use crate::frontend::PromptAnswer;
use crate::session::Ending;
use tokio::sync::mpsc;

fn ordinary(
    mode: PermissionMode,
    ending: Ending,
    answers: Vec<PromptAnswer>,
    result: usize,
) -> (Vec<RecordBody>, usize, Arc<FakeProvider>) {
    ordinary_args(
        mode,
        ending,
        answers,
        result,
        r#"{"argv":["native"],"timeout_s":5}"#,
    )
}

#[derive(Clone, Copy)]
enum Response {
    Answer(PromptAnswer),
    Cancel,
    Quit,
    ReloadThenYes,
}

fn ordinary_args(
    mode: PermissionMode,
    ending: Ending,
    answers: Vec<PromptAnswer>,
    result: usize,
    args: &str,
) -> (Vec<RecordBody>, usize, Arc<FakeProvider>) {
    ordinary_responses(
        mode,
        ending,
        answers.into_iter().map(Response::Answer).collect(),
        result,
        args,
    )
}

fn ordinary_responses(
    mode: PermissionMode,
    ending: Ending,
    answers: Vec<Response>,
    result: usize,
    args: &str,
) -> (Vec<RecordBody>, usize, Arc<FakeProvider>) {
    let fs = SimFs::new();
    let spawned = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("first", "shell", args), ("later", "shell", args)]),
        reply("done"),
    ]));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    let (mut policy, commands) = current(false);
    policy.mode = mode;
    config.policy = policy;
    config.commands = commands;
    if answers
        .iter()
        .any(|answer| matches!(answer, Response::ReloadThenYes))
    {
        config.sources = Some(Arc::new(Refresh));
    }
    config.shell = Some(Arc::new(Backend {
        fs: fs.clone(),
        spawned: Arc::clone(&spawned),
        result,
        during_prepare: None,
    }));
    let (sender, receiver) = mpsc::channel(32);
    let front = sender.clone();
    let mut answers = answers.into_iter();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&bodies);
    let session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| {
            if let EventKind::Record(appended) = event.kind {
                if let RecordBody::ApprovalRequested(requested) = &appended.record.body {
                    respond(&front, &mut answers, ending, requested);
                }
                if matches!(appended.record.body, RecordBody::TurnFinished(_)) {
                    front.try_send(Command::Quit).unwrap();
                }
                seen.lock().unwrap().push(appended.record.body);
            }
        }),
    )
    .unwrap();
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "go".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Stdin,
        }))
        .unwrap();
    block_on(session.run(receiver, ending, CancellationToken::new())).unwrap();
    let records = bodies.lock().unwrap().clone();
    (records, spawned.load(Ordering::SeqCst), provider)
}

fn respond(
    front: &mpsc::Sender<Command>,
    answers: &mut impl Iterator<Item = Response>,
    ending: Ending,
    requested: &ApprovalRequested,
) {
    let mut settled = false;
    for answer in answers.by_ref() {
        let command = match answer {
            Response::Answer(answer) => Command::Answer {
                op: requested.op,
                answer,
            },
            Response::Cancel => Command::Cancel,
            Response::Quit => Command::Quit,
            Response::ReloadThenYes => {
                front.try_send(Command::ReloadPermissions).unwrap();
                Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::Yes,
                }
            }
        };
        front.try_send(command).unwrap();
        if !matches!(
            answer,
            Response::Answer(PromptAnswer::Always | PromptAnswer::AllowEdits)
        ) {
            settled = true;
            break;
        }
    }
    assert!(
        settled || ending == Ending::Exec,
        "unexpected interactive prompt"
    );
}

#[test]
fn ordinary_steps_freeze_offer_and_bind_yes_to_each_native_intent() {
    for mode in [PermissionMode::Ask, PermissionMode::AutoEdit] {
        let (records, spawned, provider) =
            ordinary(mode, Ending::Interactive, vec![PromptAnswer::Yes; 2], 0);
        assert_eq!(spawned, 2);
        assert_eq!(provider.requests().len(), 2);
        for request in provider.requests() {
            assert_eq!(
                request
                    .tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                ["shell"]
            );
        }
        let intents = records
            .iter()
            .filter_map(|record| {
                if let RecordBody::ToolIntent(intent) = record {
                    Some(intent)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(intents.len(), 2);
        for intent in intents {
            assert!(records.iter().any(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.op==intent.op && answer.answer==Answer::Yes && answer.intent_hash==intent.intent_hash)));
        }
        assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Ok && outcome.capture.is_some() && outcome.process.unwrap().reaped)).count(),2);
        let prompt = records
            .iter()
            .find_map(|record| {
                if let RecordBody::ApprovalRequested(prompt) = record {
                    Some(&prompt.display)
                } else {
                    None
                }
            })
            .unwrap();
        assert!(
            prompt.contains("shell: \"native\"")
                && prompt.contains("runs: \"/native\"")
                && prompt.contains("Not sandboxed")
        );
    }
}

#[test]
fn ordinary_no_and_headless_calls_have_no_intent_or_native_dispatch() {
    for (ending, answers, headless) in [
        (Ending::Interactive, vec![PromptAnswer::No; 2], false),
        (Ending::Exec, vec![], true),
    ] {
        let (records, spawned, _) = ordinary(PermissionMode::Ask, ending, answers, 0);
        assert_eq!(spawned, 0);
        assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::No)).count(),2);
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied && outcome.reason==Some(DenyReason::User) && matches!(&outcome.result,Spill::Inline(text) if !headless || text.contains("headless session cannot ask")))).count(),2);
    }
}

#[test]
fn ordinary_read_only_omits_shell_before_any_permission_or_preparation() {
    let (records, spawned, provider) = ordinary(PermissionMode::ReadOnly, Ending::Exec, vec![], 0);
    assert_eq!(spawned, 0);
    assert!(
        provider
            .requests()
            .iter()
            .all(|request| request.tools.is_empty())
    );
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ToolIntent(_)
    )));
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.reason==Some(DenyReason::NotOffered))).count(),2);
}

#[test]
fn preparation_stops_preserve_pre_intent_lifecycle_classes() {
    for result in [7, 8] {
        let (records, spawned, _) = ordinary(PermissionMode::Ask, Ending::Exec, vec![], result);
        assert_eq!(spawned, 0);
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::PermissionDecided(_)
                | RecordBody::ApprovalRequested(_)
                | RecordBody::ToolIntent(_)
        )));
        let first = records
            .iter()
            .find_map(|record| {
                if let RecordBody::ToolOutcome(outcome) = record {
                    Some(outcome)
                } else {
                    None
                }
            })
            .unwrap();
        if result == 7 {
            assert_eq!(first.status, ToolStatus::Error);
            assert_eq!(
                first.error.as_ref().unwrap().class,
                crate::record::ErrorClass::PreExecution
            );
        } else {
            assert_eq!(first.status, ToolStatus::NotExecuted);
        }
    }
}

#[test]
fn command_answers_cannot_relax_edit_mode_or_create_an_always_grant() {
    let (records, spawned, _) = ordinary(
        PermissionMode::Ask,
        Ending::Interactive,
        vec![
            PromptAnswer::AllowEdits,
            PromptAnswer::Always,
            PromptAnswer::Yes,
            PromptAnswer::Yes,
        ],
        0,
    );
    assert_eq!(spawned, 2);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record,RecordBody::Error(error) if error.class=="answer"))
            .count(),
        2
    );
    assert!(!records.iter().any(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)));
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, RecordBody::Policy(_)))
            .count(),
        1
    );
}

#[test]
fn oversized_complete_display_fails_closed_before_any_approval_or_intent() {
    let args =
        serde_json::json!({"argv":["native","\u{1}".repeat(8186)],"timeout_s":5}).to_string();
    assert!(ShellCall::validate(&serde_json::from_str(&args).unwrap()).is_ok());
    let (records, spawned, _) =
        ordinary_args(PermissionMode::Ask, Ending::Interactive, vec![], 10, &args);
    assert_eq!(spawned, 0);
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
    )));
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Error && outcome.error.as_ref().unwrap().class==crate::record::ErrorClass::PreExecution && matches!(&outcome.result,Spill::Inline(text) if text.contains("complete command approval display")))).count(),2);
}

#[test]
fn complete_display_accepts_its_last_encoded_byte_and_refuses_one_more() {
    let mut prepared = Prepared {
        fs: SimFs::new(),
        spawned: Arc::new(AtomicUsize::new(0)),
        result: 0,
        roots: [spelling("data"), spelling("canonical-data")],
        env: ContentHash::of(b"{}"),
        argv: vec!["native".into(), String::new()],
        lookup: format!("/{}/z", vec!["\u{1}".repeat(254); 16].join("/")),
    };
    let redactor = Redactor::new();
    let display = shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
        .unwrap()
        .unwrap();
    let budget = MAX_INLINE_BYTES - (serde_json::to_vec(&display).unwrap().len() - 2);
    prepared.argv[1] = "\u{1}".repeat(budget / 7) + &"a".repeat(budget % 7);
    assert!(prepared.argv.iter().map(String::len).sum::<usize>() <= 8192);
    let display = shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&display).unwrap().len() - 2,
        MAX_INLINE_BYTES
    );
    prepared.argv[1].push('a');
    assert!(
        shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
            .unwrap()
            .is_none()
    );
}

struct Refresh;
impl crate::permissions::source_load::PolicySource for Refresh {
    fn attempt(
        &self,
        _: crate::permissions::source_load::Request,
    ) -> crate::permissions::source_load::SourceFuture {
        let (policy, commands) = current(true);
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

#[test]
fn ordinary_yes_rechecks_an_equal_sequence_live_companion_before_intent() {
    let (records, spawned, _) = ordinary_responses(
        PermissionMode::Ask,
        Ending::Interactive,
        vec![Response::ReloadThenYes],
        0,
        r#"{"argv":["native"],"timeout_s":5}"#,
    );
    assert_eq!(spawned, 0);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, RecordBody::Policy(_)))
            .count(),
        1
    );
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Yes)).count(),1);
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied && outcome.reason==Some(DenyReason::Rule))).count(),2);
    let decisions = records
        .iter()
        .filter_map(|record| {
            if let RecordBody::PermissionDecided(decision) = record {
                Some(decision)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[0].decision, Decision::Ask);
    assert_eq!(decisions[1].decision, Decision::Deny);
    assert_eq!(decisions[0].policy, decisions[1].policy);
    assert_eq!(decisions[1].live_policy.seq, decisions[1].policy);
}

#[test]
fn ordinary_prompt_cancel_denies_and_quit_leaves_the_exact_prompt_for_recovery() {
    for answer in [Response::Cancel, Response::Quit] {
        let (records, spawned, provider) = ordinary_responses(
            PermissionMode::Ask,
            Ending::Interactive,
            vec![answer],
            0,
            r#"{"argv":["native"],"timeout_s":5}"#,
        );
        assert_eq!(spawned, 0);
        assert_eq!(provider.requests().len(), 1);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, RecordBody::ApprovalRequested(_)))
                .count(),
            1
        );
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        if matches!(answer, Response::Cancel) {
            assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::No)).count(),1);
            assert!(records.iter().any(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied)));
            assert!(records.iter().any(|record|matches!(record,RecordBody::TurnFinished(finished) if finished.reason==TurnEnd::Cancelled)));
        } else {
            let op = records
                .iter()
                .find_map(|record| {
                    if let RecordBody::ApprovalRequested(request) = record {
                        Some(request.op)
                    } else {
                        None
                    }
                })
                .unwrap();
            assert!(!records.iter().any(
                |record| matches!(record, RecordBody::ApprovalAnswered(answer) if answer.op == op)
            ));
            assert!(!records.iter().any(
                |record| matches!(record, RecordBody::ToolOutcome(outcome) if outcome.op == op)
            ));
            assert!(records.iter().any(|record|matches!(record, RecordBody::ToolOutcome(outcome) if outcome.op != op && outcome.status==ToolStatus::NotExecuted)));
            assert!(records.iter().any(|record|matches!(record,RecordBody::TurnFinished(finished) if finished.reason==TurnEnd::Cancelled)));
            assert!(matches!(records.last(), Some(RecordBody::Shutdown(_))));
        }
    }
}

#[test]
fn repository_runner_classification_is_explicit_and_includes_all_retained_names() {
    let roots = [spelling("data"), spelling("canonical-data")];
    for name in [
        "sh", "ash", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "csh", "tcsh", "fish", "pwsh",
        "python", "python2", "python3", "pypy", "pypy3", "node", "nodejs", "deno", "bun", "ruby",
        "perl", "php", "lua", "luajit", "cargo", "rustc", "go", "make", "gmake", "cmake", "ninja",
        "npm", "npx", "pnpm", "yarn", "gradle", "mvn", "java", "javac", "dotnet",
    ] {
        let command = CommandView {
            names: [name, "native", "native"],
            ..view(&[], &[], &roots)
        };
        assert!(
            shell_dispatch::display::runs_repository_code(command),
            "{name}"
        );
    }
    assert!(!shell_dispatch::display::runs_repository_code(view(
        &[],
        &[],
        &roots
    )));
    assert!(shell_dispatch::display::runs_repository_code(CommandView {
        worktree_components: Some(&[b"native"]),
        ..view(&[], &[], &roots)
    }));
}
