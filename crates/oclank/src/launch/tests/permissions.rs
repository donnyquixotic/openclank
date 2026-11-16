use std::sync::Mutex;

use oclank_core::frontend::{Command, Event, EventKind, PermissionEvent, PromptAnswer, Submission};
use oclank_core::permissions::{SecretExclusions, builtin_policy};
use oclank_core::record::{Appended, ApprovalRequested, ContentHash, Record, RecordBody, Seq};
use oclank_core::session::Ending;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::super::*;
use crate::policy_sources::asynchronous::Sources;
use crate::policy_sources::start::tests::Fixture;

fn questions() -> Vec<Event> {
    let f = Fixture::new();
    let binding = repository::Binding::Plain(f.scope().worktree.into());
    let connection = connect::echo(&"echo/echo".parse().unwrap()).unwrap();
    let mut current = builtin_policy(PermissionMode::Ask, f.sandbox.clone());
    current.secret_exclusions = Some(SecretExclusions::new(["held/**".parse().unwrap()]));
    let source = Sources::new(
        f.data.clone(),
        binding.clone(),
        Arc::clone(&connection.redactor),
    );
    let id = SessionId::generate();
    let layout = Layout::new(f.data.join("sessions").join(id.to_string()));
    let writer = Writer::create(
        Arc::new(FileSystem),
        Arc::clone(&connection.redactor),
        layout,
        binding.session(id),
    )
    .unwrap();
    let mut config = setup(connection, current, PermissionMode::FullAuto);
    config.sources = Some(Arc::new(source));
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::ReloadPermissions).unwrap();
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let seen = Arc::clone(&events);
    let session = Session::start(
        writer,
        config,
        Box::new(move |event| {
            if matches!(
                &event.kind,
                EventKind::Permissions(PermissionEvent::Question { .. })
            ) {
                let mut events = seen.lock().unwrap();
                events.push(event);
                sender
                    .try_send(if events.len() == 1 {
                        Command::ReloadPermissions
                    } else {
                        Command::Quit
                    })
                    .unwrap();
            }
        }),
    )
    .unwrap();
    runtime()
        .unwrap()
        .block_on(session.run(commands, Ending::Interactive, CancellationToken::new()))
        .unwrap();
    let events = Arc::try_unwrap(events).unwrap().into_inner().unwrap();
    assert_eq!(events.len(), 2);
    events
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn approval(question: &Event) -> Event {
    Event {
        session: question.session,
        depth: 0,
        kind: EventKind::Record(Box::new(Appended {
            seq: Seq(8),
            line: String::new(),
            record: Record {
                seq: Seq(8),
                at: "2026-11-11T00:00:00Z".into(),
                redacted: false,
                body: RecordBody::ApprovalRequested(ApprovalRequested {
                    op: Seq(7),
                    intent_hash: ContentHash::of(b"edit"),
                    display: "edit original target".into(),
                    for_session: None,
                }),
            },
        })),
    }
}

#[test]
fn source_questions_preserve_edit_and_draft_and_replace_the_token_and_default() {
    let events = questions();
    let EventKind::Permissions(PermissionEvent::Question { id: first, .. }) = events[0].kind else {
        panic!("question");
    };
    let EventKind::Permissions(PermissionEvent::Question { id: second, .. }) = events[1].kind
    else {
        panic!("question");
    };
    assert_ne!(first, second);
    let mut app = oclank_tui::App::new(Arc::new(Redactor::new()));
    app.paste("draft");
    app.apply(&approval(&events[0]));
    app.apply(&events[0]);
    assert_eq!(app.key(key(KeyCode::Up)), None);
    app.apply(&events[1]);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AnswerPermissions {
            id: second,
            accepted: false
        })
    );
    assert!(app.working(), "answer waits for its engine acknowledgement");
    assert_eq!(
        app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Some(Command::Cancel)
    );
    app.apply(&Event {
        session: events[0].session,
        depth: 0,
        kind: EventKind::Permissions(PermissionEvent::Stopped {
            message: "retained".into(),
        }),
    });
    app.apply(&progress(&events[0], PermissionEvent::CommandHandled));
    assert_eq!(
        app.key(key(KeyCode::Char('y'))),
        Some(Command::Answer {
            op: Seq(7),
            answer: PromptAnswer::Yes
        })
    );
    assert!(
        matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == "draft")
    );
}

#[test]
fn source_answers_remain_cancellable_before_the_engine_responds_without_losing_a_draft() {
    let events = questions();
    for draft in ["", "draft"] {
        let mut app = oclank_tui::App::new(Arc::new(Redactor::new()));
        app.paste(draft);
        app.apply(&events[0]);
        assert!(matches!(
            app.key(key(KeyCode::Char('y'))),
            Some(Command::AnswerPermissions { accepted: true, .. })
        ));
        assert!(app.working());
        assert_eq!(
            app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(Command::Cancel)
        );
        assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
        app.apply(&Event {
            session: events[0].session,
            depth: 0,
            kind: EventKind::Permissions(PermissionEvent::Stopped {
                message: "retained".into(),
            }),
        });
        app.apply(&progress(&events[0], PermissionEvent::CommandHandled));
        if !draft.is_empty() {
            assert!(
                matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
            );
        }
    }
}

fn progress(question: &Event, progress: PermissionEvent) -> Event {
    Event {
        session: question.session,
        depth: 0,
        kind: EventKind::Permissions(progress),
    }
}

#[test]
fn pending_permission_cancel_preempts_edit_prompt() {
    let events = questions();
    let EventKind::Permissions(PermissionEvent::Question {
        id: replacement, ..
    }) = events[1].kind
    else {
        panic!("question")
    };
    for accepted in [false, true] {
        for draft in ["", "draft"] {
            let mut app = oclank_tui::App::new(Arc::new(Redactor::new()));
            app.paste(draft);
            app.apply(&approval(&events[0]));
            app.apply(&events[0]);
            assert!(
                matches!(app.key(key(KeyCode::Char(if accepted {'y'} else {'n'}))), Some(Command::AnswerPermissions {accepted: answer, ..}) if answer == accepted)
            );
            app.apply(&events[1]);
            for _ in 0..2 {
                assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
                assert_eq!(
                    app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                    Some(Command::Cancel)
                );
            }
            assert_eq!(
                app.key(key(KeyCode::Char('y'))),
                None,
                "no second command before acknowledgement"
            );
            app.apply(&progress(&events[0], PermissionEvent::CommandHandled));
            assert_eq!(
                app.key(key(KeyCode::Enter)),
                Some(Command::AnswerPermissions {
                    id: replacement,
                    accepted: false
                }),
                "replacement default and token survive acknowledgement"
            );
            app.apply(&progress(
                &events[0],
                PermissionEvent::Stopped {
                    message: "retained".into(),
                },
            ));
            assert_eq!(
                app.key(key(KeyCode::Esc)),
                Some(Command::Cancel),
                "completion cannot acknowledge a pending answer"
            );
            app.apply(&progress(&events[0], PermissionEvent::CommandHandled));
            assert_eq!(
                app.key(key(KeyCode::Char('y'))),
                Some(Command::Answer {
                    op: Seq(7),
                    answer: PromptAnswer::Yes
                }),
                "edit prompt survives cancellation"
            );
            if !draft.is_empty() {
                assert!(
                    matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
                );
            }
        }
    }
}
