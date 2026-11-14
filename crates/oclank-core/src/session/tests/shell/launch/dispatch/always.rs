//! Ordinary model steps turn preview acceptance into durable storage and one exact same-turn grant.

use super::*;
use crate::frontend::{ShellAnswer, ShellMenu, ShellPromptId};

mod authority;
mod source;
use source::{Source, Storage};

#[derive(Clone, Copy)]
enum Consent {
    Accept,
    Back,
    Cancel,
    Quit,
    No,
    ReloadAfter,
    ReloadAtGrant,
    TwoTurns,
    StaleYes,
    WrongOp,
    Mandatory,
    Unavailable,
}
struct Run {
    records: Vec<RecordBody>,
    spawned: usize,
    source: Arc<Source>,
    menus: Vec<(ShellPromptId, ShellMenu)>,
    completion: RunCompletion,
}
fn provider(storage: Storage, consent: Consent) -> Arc<FakeProvider> {
    let args = r#"{"argv":["native","build"],"timeout_s":5}"#;
    let first_args = if storage == Storage::SnapshotPriority {
        r#"{"argv":["native","build","-x"],"timeout_s":5}"#
    } else {
        args
    };
    let other = r#"{"argv":["native","other"],"timeout_s":5}"#;
    let mut replies = vec![
        calls(&[
            ("first", "shell", first_args),
            ("again", "shell", args),
            ("unrelated", "shell", other),
        ]),
        reply("done"),
    ];
    if matches!(consent, Consent::TwoTurns) {
        replies.extend([calls(&[("next", "shell", args)]), reply("done")]);
    }
    Arc::new(FakeProvider::new(replies))
}

fn run(storage: Storage, consent: Consent, ending: Ending) -> Run {
    let fs = SimFs::new();
    let spawned = Arc::new(AtomicUsize::new(0));
    let provider = provider(storage, consent);
    let source = Arc::new(Source {
        fs: fs.clone(),
        mode: storage,
        rule: Mutex::new(None),
        stores: AtomicUsize::new(0),
        loads: AtomicUsize::new(0),
    });
    let mut config = setup(provider, &PLAIN);
    let (policy, commands) = current(false);
    config.policy = policy;
    config.commands = commands;
    if storage == Storage::SnapshotPriority {
        let initial = source::snapshot();
        config.policy = initial.policy;
        config.commands = initial.commands;
    }
    config.sources = if matches!(consent, Consent::Unavailable) {
        None
    } else {
        Some(source.clone())
    };
    config.shell = Some(Arc::new(Backend {
        fs: fs.clone(),
        spawned: Arc::clone(&spawned),
        result: if matches!(consent, Consent::Mandatory) {
            11
        } else {
            0
        },
        during_prepare: None,
    }));
    let (sender, receiver) = mpsc::channel(32);
    let front = sender.clone();
    let records = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&records);
    let menus = Arc::new(Mutex::new(vec![]));
    let shown = Arc::clone(&menus);
    let mut first = None;
    let mut refreshed = false;
    let session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| match event.kind {
            EventKind::ShellPrompt { id, menu } => {
                let initial = *first.get_or_insert(id.op);
                if id.op == initial {
                    respond(&front, id, &menu, consent);
                } else {
                    front
                        .try_send(Command::AnswerShell {
                            id,
                            answer: ShellAnswer::No,
                        })
                        .unwrap();
                }
                shown.lock().unwrap().push((id, menu));
            }
            EventKind::Record(appended) => {
                let reload = matches!(consent, Consent::ReloadAfter) && matches!(&appended.record.body, RecordBody::ToolOutcome(outcome) if Some(outcome.op)==first)
                    || matches!(consent, Consent::ReloadAtGrant) && matches!(&appended.record.body, RecordBody::PermissionDecided(decision) if decision.decision==Decision::Allow);
                if reload && !refreshed { refreshed = true; front.try_send(Command::ReloadPermissions).unwrap(); }
                if let RecordBody::TurnFinished(turn) = &appended.record.body {
                    if matches!(consent, Consent::TwoTurns) && turn.turn == 1 {
                        front.try_send(Command::ReloadPermissions).unwrap();
                        front.try_send(Command::Submit(crate::frontend::Submission { text:"next turn".into(), attachments:vec![], images:vec![], source:InputSource::Tui })).unwrap();
                    } else { front.try_send(Command::Quit).unwrap(); }
                }
                seen.lock().unwrap().push(appended.record.body);
            }
            _ => (),
        }),
    )
    .unwrap();
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "go".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Tui,
        }))
        .unwrap();
    let completion = block_on(session.run(receiver, ending, CancellationToken::new())).unwrap();
    Run {
        records: records.lock().unwrap().clone(),
        spawned: spawned.load(Ordering::SeqCst),
        source,
        menus: menus.lock().unwrap().clone(),
        completion,
    }
}
fn respond(front: &mpsc::Sender<Command>, id: ShellPromptId, menu: &ShellMenu, consent: Consent) {
    let command = match (menu, consent) {
        (_, Consent::WrongOp) => {
            front
                .try_send(Command::AnswerShell {
                    id: ShellPromptId {
                        op: Seq(id.op.0 + 1),
                        generation: id.generation,
                    },
                    answer: ShellAnswer::Yes,
                })
                .unwrap();
            Command::AnswerShell {
                id,
                answer: ShellAnswer::No,
            }
        }
        (ShellMenu::Initial { always }, Consent::Mandatory | Consent::Unavailable) => {
            assert!(!always);
            front
                .try_send(Command::AnswerShell {
                    id,
                    answer: ShellAnswer::Always,
                })
                .unwrap();
            Command::AnswerShell {
                id,
                answer: ShellAnswer::No,
            }
        }
        (_, Consent::No) => Command::AnswerShell {
            id,
            answer: ShellAnswer::No,
        },
        (ShellMenu::Initial { always }, _) => {
            assert!(*always);
            Command::AnswerShell {
                id,
                answer: ShellAnswer::Always,
            }
        }
        (
            ShellMenu::Rule { .. },
            Consent::Accept | Consent::ReloadAfter | Consent::ReloadAtGrant | Consent::TwoTurns,
        ) => Command::AnswerShell {
            id,
            answer: ShellAnswer::Accept,
        },
        (ShellMenu::Rule { .. }, Consent::Cancel) => Command::Cancel,
        (ShellMenu::Rule { .. }, Consent::Quit) => Command::Quit,
        (ShellMenu::Rule { .. }, Consent::Back | Consent::StaleYes) => {
            front
                .try_send(Command::AnswerShell {
                    id: ShellPromptId::initial(id.op),
                    answer: ShellAnswer::Yes,
                })
                .unwrap();
            Command::AnswerShell {
                id,
                answer: ShellAnswer::Back,
            }
        }
        (ShellMenu::Command { .. }, Consent::StaleYes) => {
            front
                .try_send(Command::AnswerShell {
                    id: ShellPromptId::initial(id.op),
                    answer: ShellAnswer::Yes,
                })
                .unwrap();
            Command::AnswerShell {
                id,
                answer: ShellAnswer::No,
            }
        }
        (ShellMenu::Command { .. }, Consent::Back) => {
            front
                .try_send(Command::AnswerShell {
                    id: ShellPromptId {
                        op: id.op,
                        generation: id.generation - 1,
                    },
                    answer: ShellAnswer::Accept,
                })
                .unwrap();
            Command::AnswerShell {
                id,
                answer: ShellAnswer::Yes,
            }
        }
        _ => panic!("unexpected command stage"),
    };
    front.try_send(command).unwrap();
}

#[test]
fn ordinary_always_acceptance_closes_before_native_intent_and_only_its_rule_grants() {
    let run = run(Storage::Repository, Consent::Accept, Ending::Interactive);
    assert_eq!(run.spawned, 2);
    assert_eq!(run.source.stores.load(Ordering::SeqCst), 1);
    assert_eq!(run.source.loads.load(Ordering::SeqCst), 1);
    let closure = run
        .records
        .iter()
        .find_map(|body| {
            if let RecordBody::Policy(policy) = body {
                policy.from_answer.map(|_| policy)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(closure.rules.len(), 2);
    let decisions = run
        .records
        .iter()
        .filter_map(|body| {
            if let RecordBody::PermissionDecided(decision) = body {
                Some(decision)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        decisions
            .iter()
            .map(|decision| decision.decision)
            .collect::<Vec<_>>(),
        [Decision::Ask, Decision::Allow, Decision::Ask]
    );
    let grant = decisions[1].rule.unwrap().unwrap();
    assert_eq!(grant.index, 0);
    assert!(grant.policy > decisions[1].policy);
    assert_eq!(
        run.records
            .iter()
            .filter(|body| matches!(body, RecordBody::ApprovalRequested(_)))
            .count(),
        2
    );
    assert_eq!(run.records.iter().filter(|body|matches!(body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)).count(),1);
    assert!(matches!(run.menus[1].1, ShellMenu::Rule { .. }));
}
#[test]
fn global_equality_and_declined_repository_closures_grant_nothing_to_the_turn() {
    for mode in [Storage::Global, Storage::Declined] {
        let run = run(mode, Consent::Accept, Ending::Interactive);
        assert_eq!(run.spawned, 1);
        assert!(!run.records.iter().any(|body|matches!(body,RecordBody::PermissionDecided(decision) if decision.decision==Decision::Allow)));
    }
}
#[test]
fn back_keeps_one_durable_request_and_refuses_prior_stage_answers() {
    let run = run(Storage::Repository, Consent::Back, Ending::Interactive);
    assert_eq!(run.spawned, 1);
    assert_eq!(run.source.stores.load(Ordering::SeqCst), 0);
    assert_eq!(
        run.menus
            .iter()
            .take(3)
            .map(|(id, _)| id.generation)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(
        run.records
            .iter()
            .filter(|body| matches!(body,RecordBody::Error(error) if error.class=="answer"))
            .count(),
        2
    );
    assert!(!run.records.iter().any(
        |body| matches!(body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)
    ));
}
#[test]
fn preview_cancel_quit_no_and_headless_do_not_store_or_spawn() {
    for (consent, ending) in [
        (Consent::Cancel, Ending::Interactive),
        (Consent::Quit, Ending::Interactive),
        (Consent::No, Ending::Interactive),
        (Consent::Accept, Ending::Exec),
    ] {
        let run = run(Storage::Repository, consent, ending);
        assert_eq!(run.spawned, 0);
        assert_eq!(run.source.stores.load(Ordering::SeqCst), 0);
        assert!(!run.records.iter().any(|body|matches!(body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)));
    }
}
#[test]
fn ordinary_store_or_load_failure_holds_the_creating_call_and_stops_later_dispatch() {
    for storage in [Storage::StoreFailure, Storage::LoadFailure] {
        let run = run(storage, Consent::Accept, Ending::Interactive);
        assert_eq!(run.spawned, 0);
        let creating = run
            .records
            .iter()
            .find_map(|body| {
                if let RecordBody::ApprovalAnswered(answer) = body {
                    Some(answer.op)
                } else {
                    None
                }
            })
            .unwrap();
        assert!(
            !run.records
                .iter()
                .any(|body| matches!(body, RecordBody::ToolIntent(_)))
        );
        let outcomes = run
            .records
            .iter()
            .filter_map(|body| {
                if let RecordBody::ToolOutcome(outcome) = body {
                    Some(outcome)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(outcomes.len(), 2);
        assert!(
            outcomes
                .iter()
                .all(|outcome| outcome.op != creating && outcome.status == ToolStatus::NotExecuted)
        );
        assert!(
            run.records
                .iter()
                .any(|body| matches!(body,RecordBody::Error(error) if error.class=="grant"))
        );
        assert!(matches!(
            run.completion,
            RunCompletion::Completed(Some(TurnEnd::Error))
        ));
    }
}

#[test]
fn a_stale_yes_after_back_or_a_wrong_operation_cannot_approve_the_current_menu() {
    for consent in [Consent::StaleYes, Consent::WrongOp] {
        let run = run(Storage::Repository, consent, Ending::Interactive);
        assert_eq!(run.spawned, 0);
        assert!(
            !run.records
                .iter()
                .any(|body| matches!(body, RecordBody::ToolIntent(_)))
        );
        assert_eq!(run.source.stores.load(Ordering::SeqCst), 0);
        assert!(
            run.records
                .iter()
                .any(|body| matches!(body,RecordBody::Error(error) if error.class=="answer"))
        );
    }
}
#[test]
fn mandatory_or_known_unavailable_storage_never_offers_always_or_probes_the_store() {
    for consent in [Consent::Mandatory, Consent::Unavailable] {
        let run = run(Storage::Repository, consent, Ending::Interactive);
        assert_eq!(run.spawned, 0);
        assert_eq!(run.source.stores.load(Ordering::SeqCst), 0);
        assert!(
            run.menus
                .iter()
                .all(|(_, menu)| matches!(menu, ShellMenu::Initial { always: false }))
        );
        assert!(
            run.records
                .iter()
                .any(|body| matches!(body,RecordBody::Error(error) if error.class=="answer"))
        );
    }
}
