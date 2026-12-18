use openclank_core::frontend::{Event, EventKind};
use openclank_core::record::{Goal, Record};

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
    app.apply(&crate::testing::event(EventKind::Forked(fork)));
    assert_eq!(app.next(), Some(crate::Next::Resume(fork)));
    assert_eq!(app.take_fork_draft().as_deref(), Some("/goal tests pass"));
    assert_eq!(submit(&mut app, "/fork"), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: None })
    );
    assert_eq!(app.take_fork_draft(), None, "from here, nothing waits");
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
    ); // Picked once a turn started after the list opened, it waits too.
    let mut late = super::app();
    late.apply(&at(2, said("fix the parser")));
    assert_eq!(submit(&mut late, "/fork"), None);
    late.apply(&turn_started());
    assert_eq!(late.key(key(KeyCode::Enter)), None);
}

#[test]
fn a_forks_history_before_its_point_starts_nothing_and_says_where_it_forked() {
    use openclank_core::record::{Delegated, Forked, Header, SCHEMA};
    let parent: SessionId = "019a6d0e-7c00-7000-8000-0000000000a1".parse().unwrap();
    let child: SessionId = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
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
            from: parent,
            at: Seq(3),
        }),
    });
    let delegated = RecordBody::Delegated(Delegated {
        op: Seq(2),
        child,
        agent: "explorer".to_owned(),
        label: Some("explorer-1".to_owned()),
        checkout: None,
    });
    let records: Vec<Record> = [(1, header), (2, delegated), (3, said("go on"))]
        .into_iter()
        .map(|(seq, body)| Record {
            seq: Seq(seq),
            session: parent,
            at: String::new(),
            body,
        })
        .collect();
    let mut app = app();
    app.history(&records);
    let shown = finished(&mut app).join(
        "
",
    );
    assert!(shown.contains("Forked here"), "{shown}");
    app.submitted("/tasks".to_owned());
    assert!(!screen(&app).contains("explorer-1"), "{}", screen(&app));
}
