use openclank_core::frontend::{Event, EventKind};
use openclank_core::record::{EngineError, Goal, Record, Spending};

use crate::Next;

use super::*;

/// The record of `body` numbered `seq`, in the session `/fork` copies.
fn at(seq: u64, body: RecordBody) -> Event {
    let mut event = record(body);
    if let EventKind::Record(appended) = &mut event.kind {
        appended.record.seq = Seq(seq);
    }
    event
}

fn said(text: &str) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    })
}

#[test]
fn fork_lists_here_then_your_messages_newest_first_and_puts_the_one_picked_in_the_input() {
    let mut app = app();
    app.apply(&at(2, said("fix the parser")));
    app.apply(&at(
        9,
        RecordBody::Goal(Goal::Set {
            condition: "tests pass".to_owned(),
        }),
    ));
    app.apply(&at(10, said("tests pass")));
    assert_eq!(submit(&mut app, "/fork"), None);
    let list = screen(&app);
    assert!(list.contains("❯ From here"), "{list}");
    assert!(list.contains("  Your message: /goal tests pass"), "{list}");
    assert!(list.contains("  Your message: fix the parser"), "{list}");
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: Some(Seq(9)) }),
        "a goal's message forks from before the goal set"
    );
    let fork: SessionId = "019a6d0e-7c00-7000-8000-0000000000f1".parse().unwrap();
    let reads = vec![std::path::PathBuf::from("/elsewhere/docs")];
    app.apply(&crate::testing::event(EventKind::Forked {
        fork,
        reads: reads.clone(),
    }));
    assert_eq!(
        app.next(),
        Some(&Next::Fork {
            fork,
            draft: Some("/goal tests pass".to_owned()),
            reads,
        })
    );
}

#[test]
fn a_refused_forks_message_waits_in_no_other_session() {
    let mut app = app();
    app.apply(&at(2, said("fix the parser")));
    assert_eq!(submit(&mut app, "/fork"), None);
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: Some(Seq(2)) })
    );
    app.apply(&record(RecordBody::Error(EngineError {
        class: "fork".to_owned(),
        message: "The fork couldn't be written: no space left.".to_owned(),
    })));
    assert_eq!(submit(&mut app, "/fork"), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: None })
    );
    let fork: SessionId = "019a6d0e-7c00-7000-8000-0000000000f1".parse().unwrap();
    app.apply(&crate::testing::event(EventKind::Forked {
        fork,
        reads: Vec::new(),
    }));
    assert_eq!(
        app.next(),
        Some(&Next::Fork {
            fork,
            draft: None,
            reads: Vec::new()
        }),
        "from here, nothing waits"
    );
    let mut cleared = super::app();
    cleared.apply(&at(2, said("fix the parser")));
    assert_eq!(submit(&mut cleared, "/fork"), None);
    cleared.key(key(KeyCode::Down));
    cleared.key(key(KeyCode::Enter));
    assert_eq!(submit(&mut cleared, "/clear"), Some(Command::Quit));
    assert_eq!(cleared.next(), Some(&Next::New));
}

#[test]
fn fork_waits_for_what_runs() {
    let mut app = app();
    app.apply(&turn_started());
    assert_eq!(submit(&mut app, "/fork"), None);
    assert!(
        screen(&app).contains("Wait until no turn"),
        "{}",
        screen(&app)
    );
    let mut queued = super::app();
    queued.apply(&at(
        2,
        RecordBody::UserInput(UserInput {
            text: "and the docs".to_owned(),
            source: InputSource::Tui,
            state: InputState::Queued,
        }),
    ));
    assert_eq!(submit(&mut queued, "/fork"), None);
    assert!(
        !screen(&queued).contains("From here"),
        "{}",
        screen(&queued)
    );
    // Picked once a turn started after the list opened, it waits too.
    let mut late = super::app();
    late.apply(&at(2, said("fix the parser")));
    assert_eq!(submit(&mut late, "/fork"), None);
    late.apply(&turn_started());
    assert_eq!(late.key(key(KeyCode::Enter)), None);
}

#[test]
fn a_goal_set_during_a_turn_leaves_the_next_message_its_own() {
    let mut app = app();
    app.apply(&at(2, said("fix the parser")));
    app.apply(&at(
        4,
        RecordBody::Goal(Goal::Set {
            condition: "tests pass".to_owned(),
        }),
    ));
    app.apply(&at(
        5,
        RecordBody::UserInput(UserInput {
            text: "tests pass".to_owned(),
            source: InputSource::Tui,
            state: InputState::Queued,
        }),
    ));
    let mut delivered = crate::testing::turn_body();
    if let RecordBody::TurnStarted(started) = &mut delivered {
        started.inputs = vec![Seq(5)];
    }
    app.apply(&at(6, delivered));
    app.apply(&turn_finished(TurnEnd::Completed));
    app.apply(&at(9, said("now the docs")));
    assert_eq!(submit(&mut app, "/fork"), None);
    assert!(
        screen(&app).contains("  Your message: now the docs"),
        "{}",
        screen(&app)
    );
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: Some(Seq(9)) })
    );
    let fork: SessionId = "019a6d0e-7c00-7000-8000-0000000000f1".parse().unwrap();
    app.apply(&crate::testing::event(EventKind::Forked {
        fork,
        reads: Vec::new(),
    }));
    let draft = Some("now the docs".to_owned());
    assert_eq!(
        app.next(),
        Some(&Next::Fork {
            fork,
            draft,
            reads: Vec::new()
        })
    );
}

#[test]
fn a_resumed_sessions_messages_can_be_forked_from() {
    let goal = RecordBody::Goal(Goal::Set {
        condition: "tests pass".to_owned(),
    });
    let records: Vec<Record> = [said("fix the parser"), goal, said("tests pass")]
        .into_iter()
        .zip(2..)
        .map(|(body, seq)| Record {
            seq: Seq(seq),
            session: SessionId::generate(),
            at: String::new(),
            body,
        })
        .collect();
    let mut app = app();
    app.history(&records);
    assert_eq!(submit(&mut app, "/fork"), None);
    let list = screen(&app);
    assert!(list.contains("  Your message: fix the parser"), "{list}");
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: Some(Seq(3)) })
    );
}

/// A request in `session` costing `usd`.
fn spent(usd: &str) -> RecordBody {
    use openclank_core::record::{Money, RequestOutcome, RequestStatus, Usage};
    RecordBody::RequestOutcome(RequestOutcome {
        op: Seq(1),
        attempt: 1,
        status: RequestStatus::Completed,
        error: None,
        usage: Usage::default(),
        cost_usd: Some(usd.parse::<Money>().unwrap()),
        stop_reason: None,
    })
}

#[test]
fn a_resumed_fork_has_only_its_own_agents_and_cost_and_shows_where_it_forked() {
    use super::delegation::{CHILD, PARENT, SECOND, id};
    use openclank_core::record::{Delegated, Forked, Header, SCHEMA};
    let header = RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: "/work".to_owned(),
        model: Binding {
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
            effort: None,
        },
        openclank: "0.0.0".to_owned(),
        forked: Some(Forked {
            from: id(CHILD),
            at: Seq(4),
        }),
    });
    let delegated = |child, label: &str| {
        RecordBody::Delegated(Delegated {
            op: Seq(2),
            child: id(child),
            agent: "explorer".to_owned(),
            label: label.to_owned(),
        })
    };
    let tasked = RecordBody::UserInput(UserInput {
        text: "list who calls fetch".to_owned(),
        source: InputSource::Delegate,
        state: InputState::Immediate,
    });
    // As a resume reads them: each agent's records, numbered from 1, after
    // the record that started it, enough of them that a search by number
    // lands among them.
    let records: Vec<Record> = [
        (1, PARENT, header),
        (2, PARENT, delegated(CHILD, "explorer-1")),
        (3, PARENT, spent("5")),
        (4, PARENT, said("go on")),
        (5, PARENT, said("and then")),
        (6, PARENT, delegated(SECOND, "explorer-2")),
        (1, SECOND, tasked.clone()),
        (2, SECOND, tasked.clone()),
        (3, SECOND, tasked.clone()),
        (4, SECOND, tasked),
        (5, SECOND, spent("0.25")),
        (7, PARENT, spent("0.5")),
    ]
    .into_iter()
    .map(|(seq, session, body)| Record {
        seq: Seq(seq),
        session: id(session),
        at: String::new(),
        body,
    })
    .collect();
    let mut app = app();
    app.history(&records);
    let shown = finished(&mut app);
    let row = |text: &str| shown.iter().position(|row| row.contains(text)).unwrap();
    assert!(
        row("go on") < row("Forked here") && row("Forked here") < row("and then"),
        "{shown:?}"
    );
    // The engine's meter counts only what the fork spent.
    let meter = Spending {
        usd: "0.5".parse().unwrap(),
        ..Spending::default()
    };
    app.apply(&crate::testing::event(EventKind::Meter(meter)));
    assert_eq!(submit(&mut app, "/cost"), None);
    let cost = finished(&mut app);
    assert!(
        cost.iter()
            .any(|row| row.contains("spent this session: $0.75"))
            && cost.contains(&"requests: 2".to_owned()),
        "{cost:?}"
    );
    app.submitted("/tasks".to_owned());
    let tasks = screen(&app);
    assert!(
        tasks.contains("explorer-2") && !tasks.contains("explorer-1"),
        "{tasks}"
    );
}

#[test]
fn a_copy_of_a_session_another_process_holds_says_so_in_place_of_forked_here() {
    use openclank_core::record::{Forked, Header, SCHEMA};
    let model = Binding {
        endpoint: "local".to_owned(),
        model: "qwen".to_owned(),
        effort: None,
    };
    let header = RecordBody::Header(Header {
        schema: SCHEMA,
        workspace: "/work".to_owned(),
        model: model.clone(),
        openclank: "0.0.0".to_owned(),
        forked: Some(Forked {
            from: SessionId::generate(),
            at: Seq(2),
        }),
    });
    let records: Vec<Record> = [header, said("go on")]
        .into_iter()
        .zip(1..)
        .map(|(body, seq)| Record {
            seq: Seq(seq),
            session: SessionId::generate(),
            at: String::new(),
            body,
        })
        .collect();
    let mut app = app().with_start(&crate::Start {
        folder: "/work".to_owned(),
        model,
        model_note: None,
        offer_init: false,
        mcp: Vec::new(),
        sandbox: crate::SandboxCheck::NotChecked,
        wide_folder: None,
        copied: Some("That session is open in another OpenClank process".to_owned()),
    });
    app.history(&records);
    let shown = finished(&mut app);
    assert!(
        shown.contains(&"That session is open in another OpenClank process".to_owned()),
        "{shown:?}"
    );
    assert!(!shown.join(" ").contains("Forked here"), "{shown:?}");
}

#[test]
fn a_forks_copied_turns_end_as_they_did_live() {
    use super::delegation::{CHILD, PARENT, id};
    use crate::status::Price;
    use openclank_core::record::{Forked, Header, SCHEMA, TurnFinished, Usage};
    let header = |forked| {
        RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: "/work".to_owned(),
            model: Binding {
                endpoint: "local".to_owned(),
                model: "small".to_owned(),
                effort: None,
            },
            openclank: "0.0.0".to_owned(),
            forked,
        })
    };
    let ended = RecordBody::TurnFinished(TurnFinished {
        turn: 1,
        reason: TurnEnd::Completed,
        steps: 1,
        usage: Usage {
            input: 120,
            output: 12,
            ..Usage::default()
        },
        cost_usd: Spending {
            usd: "0.25".parse().unwrap(),
            ..Spending::default()
        },
    });
    let end = |app: &mut App| {
        let shown = finished(app);
        shown.into_iter().find(|row| row.contains("done")).unwrap()
    };
    let forked = Some(Forked {
        from: id(CHILD),
        at: Seq(2),
    });
    let copied: Vec<Record> = [header(forked), ended.clone()]
        .into_iter()
        .zip(1..)
        .map(|(body, seq)| Record {
            seq: Seq(seq),
            session: id(PARENT),
            at: String::new(),
            body,
        })
        .collect();
    for (price, line) in [
        (Price::Local, "● done · 132 tokens"),
        (Price::Known, "● done · $0.25"),
    ] {
        let app = || app().with_model_prices(move |_| price);
        let (mut live, mut replayed) = (app(), app());
        live.apply(&at(1, header(None)));
        live.apply(&at(2, ended.clone()));
        replayed.history(&copied);
        assert_eq!(end(&mut live), line);
        assert_eq!(end(&mut replayed), line);
    }
}
