//! An approval asked while you type, which opens once you've stopped for a
//! second, on a clock the tests move.

use std::time::{Duration, Instant};

use openclank_core::frontend::{Event, EventKind, PromptAnswer, View};
use openclank_core::record::{Answer, ApprovalAnswered};

use super::delegation::{CHILD, PARENT, SECOND, asking, id, in_background, in_session};
use super::*;
use crate::app::{Open, Question};
use crate::resume::{Resumable, ResumeList};
use crate::terminal::block_unseen;
use crate::testing::event;

/// A session with a turn and two background agents running, at the moment
/// a test starts, milliseconds from which it tells the time.
struct Desk {
    app: App,
    start: Instant,
}

impl Desk {
    fn new(view: View) -> Self {
        let mut desk = Self {
            app: app().with_view(view),
            start: Instant::now(),
        };
        desk.apply(0, &turn_started());
        desk.apply(0, &in_background(CHILD, "explorer-1"));
        desk.apply(0, &in_background(SECOND, "explorer-2"));
        desk
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn apply(&mut self, ms: u64, event: &Event) {
        self.app.apply_at(event, self.at(ms));
    }

    /// `session` asks to run `command`.
    fn asks(&mut self, ms: u64, session: &str, command: &str) {
        for event in asking(session, command) {
            self.apply(ms, &event);
        }
    }

    fn press(&mut self, ms: u64, key: KeyEvent) -> Option<Command> {
        self.app.key_answering(key, false, self.at(ms))
    }

    fn types(&mut self, ms: u64, text: &str) {
        for c in text.chars() {
            assert_eq!(self.press(ms, key(KeyCode::Char(c))), None, "{c}");
        }
    }

    /// Whether the terminal's loop opens an approval, as it looks at `ms`
    /// with nothing typed or arrived since.
    fn opens(&mut self, ms: u64) -> bool {
        self.app.open_held(self.at(ms))
    }

    fn draft(&self) -> &str {
        self.app.input.text().0
    }
}

/// The question `session` asks with [`asking`].
fn question(session: &str) -> Question {
    let agent = (session != PARENT).then(|| id(session));
    Question::Prompt(agent, Seq(7))
}

fn answer(session: &str, answer: PromptAnswer) -> Command {
    Command::Answer {
        session: (session != PARENT).then(|| id(session)),
        op: Seq(7),
        answer,
    }
}

#[test]
fn an_approval_asked_as_you_type_leaves_your_keys_to_the_draft_until_a_second_after_the_last() {
    for (session, view) in [
        (PARENT, View::Normal),
        (PARENT, View::Minimal),
        (CHILD, View::Normal),
        (CHILD, View::Minimal),
    ] {
        let mut desk = Desk::new(view);
        desk.types(0, "ok ");
        desk.asks(200, session, "make deploy");
        assert_eq!(desk.app.question(), None);
        desk.types(300, "any");
        assert_eq!(desk.draft(), "ok any");
        let shown = finished(&mut desk.app).join("\n") + &screen(&desk.app);
        assert!(!shown.contains("make deploy"), "{shown}");
        assert!(!shown.contains("needs you"), "{shown}");

        let sent = desk.press(400, key(KeyCode::Enter));
        assert!(
            matches!(&sent, Some(Command::Submit(sent)) if sent.text == "ok any"),
            "{sent:?}"
        );
        assert_eq!(desk.app.take_settled(), []);

        assert!(!desk.opens(1_399));
        assert!(desk.opens(1_400), "with no key since");
        assert_eq!(desk.app.question(), Some(question(session)));
        let shown = finished(&mut desk.app).join("\n");
        assert!(shown.contains("make deploy"), "{shown}");
        assert!(screen(&desk.app).contains("needs you"));
        assert_eq!(
            desk.press(1_500, key(KeyCode::Char('y'))),
            Some(answer(session, PromptAnswer::Yes))
        );
    }
}

#[test]
fn each_key_and_paste_the_input_box_takes_restarts_the_second() {
    let mut desk = Desk::new(View::Normal);
    desk.types(0, "o");
    desk.asks(200, PARENT, "make deploy");
    desk.types(750, "k");
    assert!(!desk.opens(1_749));
    let pasted = desk.at(1_749);
    desk.app.paste_at("pasted", pasted);
    assert!(!desk.opens(2_748));
    // Enter on what the menu lists, and the menu's own keys.
    desk.press(2_748, ctrl('u'));
    desk.types(2_748, "/");
    desk.press(3_000, key(KeyCode::Down));
    assert!(!desk.opens(3_999));
    desk.press(3_999, key(KeyCode::Tab));
    assert!(!desk.opens(4_998));
    // A search through the history, and an Enter that sends nothing.
    desk.press(4_998, ctrl('r'));
    desk.press(5_500, key(KeyCode::Esc));
    desk.press(5_500, ctrl('u'));
    desk.press(6_000, key(KeyCode::Enter));
    assert!(!desk.opens(6_999));
    assert!(desk.opens(7_000));
}

#[test]
fn a_tab_a_search_key_and_up_for_what_is_queued_each_restart_the_second() {
    for (before, pressed) in [
        (None, key(KeyCode::Tab)),
        (Some(ctrl('r')), key(KeyCode::Char('x'))),
        (None, key(KeyCode::Up)),
    ] {
        let mut desk = Desk::new(View::Normal);
        desk.apply(0, &record(queued("after this")));
        if let Some(before) = before {
            desk.press(0, before);
        }
        let sent = desk.press(2_000, pressed);
        let up = pressed.code == KeyCode::Up;
        assert_eq!(sent, up.then_some(Command::TakeBack));
        desk.asks(2_100, PARENT, "make deploy");
        assert!(!desk.opens(2_999), "{pressed:?}");
        assert!(desk.opens(3_000), "{pressed:?}");
    }
}

/// `/model`'s list open, then `/resume`'s, each over one entry.
fn filtering() -> [Desk; 2] {
    let mut models = Desk::new(View::Normal);
    models.app.models = vec!["local/small".parse().unwrap()];
    let start = models.start;
    models.app.paste_at("/model", start);
    assert_eq!(models.press(0, key(KeyCode::Enter)), None);
    let mut sessions = Desk::new(View::Normal);
    let listed = Resumable {
        id: id(PARENT),
        used: None,
        first: "a small fix".to_owned(),
        last: None,
        fork: false,
    };
    sessions.app.picker = ResumeList::new(vec![listed]).map(Open::Resume);
    [models, sessions]
}

#[test]
fn what_a_lists_filter_takes_restarts_the_second_and_its_other_keys_do_not() {
    for mut desk in filtering() {
        for (ms, code) in [(2_000, KeyCode::Char('a')), (2_500, KeyCode::Backspace)] {
            assert_eq!(desk.press(ms, key(code)), None);
        }
        desk.asks(2_600, PARENT, "make deploy");
        assert!(!desk.opens(3_499));
        let pasted = desk.at(3_499);
        desk.app.paste_at("small", pasted);
        assert_eq!(desk.draft(), "", "the filter took it");
        assert!(!desk.opens(4_498));
        assert!(desk.opens(4_499));
    }
    for pressed in [KeyCode::Down, KeyCode::Up, KeyCode::Esc] {
        for mut desk in filtering() {
            desk.press(2_000, key(pressed));
            desk.asks(2_000, PARENT, "make deploy");
            assert_eq!(desk.app.question(), Some(question(PARENT)), "{pressed}");
        }
    }
}

#[test]
fn an_approval_opens_at_once_when_the_input_box_took_nothing_for_a_second() {
    for session in [PARENT, CHILD] {
        let mut desk = Desk::new(View::Normal);
        desk.asks(0, session, "make");
        assert_eq!(desk.app.question(), Some(question(session)), "never typed");

        let mut desk = Desk::new(View::Normal);
        desk.types(0, "a draft");
        desk.asks(1_000, session, "make");
        assert_eq!(desk.app.question(), Some(question(session)), "a second ago");
    }
}

#[test]
fn keys_the_input_box_does_not_take_hold_nothing() {
    let mut desk = Desk::new(View::Normal);
    for pressed in [
        key(KeyCode::BackTab),
        ctrl('o'),
        ctrl('x'),
        key(KeyCode::F(5)),
        key(KeyCode::Esc),
        ctrl('c'),
    ] {
        desk.press(0, pressed);
    }
    desk.asks(0, PARENT, "make");
    assert_eq!(desk.app.question(), Some(question(PARENT)));
    // Nor do the keys that answer it hold the next.
    desk.asks(0, CHILD, "make test");
    desk.press(10, key(KeyCode::Down));
    desk.press(10, key(KeyCode::Char('n')));
    assert_eq!(desk.app.question(), Some(question(CHILD)));
}

#[test]
fn approvals_held_together_open_one_at_a_time_in_the_order_asked() {
    let mut desk = Desk::new(View::Normal);
    desk.types(0, "o");
    desk.asks(100, CHILD, "make build");
    desk.asks(200, PARENT, "make deploy");
    // Asked as the second ends, it still waits its turn.
    desk.asks(1_000, SECOND, "make test");
    for session in [CHILD, PARENT, SECOND] {
        assert_eq!(desk.app.question(), Some(question(session)));
        assert_eq!(
            desk.press(1_100, key(KeyCode::Char('n'))),
            Some(answer(session, PromptAnswer::No))
        );
    }
    assert_eq!(desk.app.question(), None);
    assert!(!desk.opens(5_000));
}

#[test]
fn a_paste_under_an_open_approval_holds_the_one_behind_it() {
    let mut desk = Desk::new(View::Normal);
    desk.asks(0, CHILD, "make build");
    desk.asks(0, PARENT, "make deploy");
    let pasted = desk.at(500);
    desk.app.paste_at("a note", pasted);
    desk.press(600, key(KeyCode::Char('n')));
    assert_eq!(desk.app.question(), None);
    assert!(desk.opens(1_500));
    assert_eq!(desk.app.question(), Some(question(PARENT)));
}

#[test]
fn a_held_approval_goes_with_its_turn_its_agent_or_its_answer() {
    let ended = |session| {
        let EventKind::Record(finished) = turn_finished(TurnEnd::Cancelled).kind else {
            unreachable!()
        };
        in_session(session, finished.record.body)
    };
    let answered = in_session(
        PARENT,
        RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: Seq(7),
            answer: Answer::No,
            always: Vec::new(),
        }),
    );
    for (session, gone) in [
        (PARENT, ended(PARENT)),
        (CHILD, ended(CHILD)),
        (PARENT, answered),
    ] {
        let mut desk = Desk::new(View::Normal);
        desk.types(0, "o");
        desk.asks(100, session, "make deploy");
        desk.asks(100, SECOND, "make test");
        if session == PARENT {
            let stop = desk.press(200, key(KeyCode::Esc));
            assert_eq!(stop, Some(Command::Cancel), "Esc still stops the turn");
        }
        desk.apply(300, &gone);
        assert!(desk.opens(1_000));
        assert_eq!(
            desk.app.question(),
            Some(question(SECOND)),
            "the other stays"
        );
        let shown = finished(&mut desk.app).join("\n");
        assert!(!shown.contains("make deploy"), "{shown}");
        desk.press(1_100, key(KeyCode::Char('n')));
        assert_eq!(desk.app.question(), None);
    }
}

#[test]
fn the_title_and_one_bell_come_with_a_held_approval_not_before() {
    let mut desk = Desk::new(View::Normal);
    desk.app.focus(false);
    desk.types(0, "o");
    desk.asks(100, PARENT, "make deploy");
    assert!(!desk.app.title().contains("needs you"));
    assert!(!desk.app.take_bell());
    assert!(desk.opens(1_000));
    assert!(desk.app.title().contains("needs you"));
    assert!(desk.app.take_bell());
    assert!(!desk.opens(1_020));
    assert!(!desk.app.take_bell(), "once");
}

#[test]
fn a_confirmation_opens_as_you_type() {
    let mut desk = Desk::new(View::Normal);
    desk.types(0, "o");
    let asks = event(EventKind::UndoAsks {
        turn: 2,
        text: "Undo turn 2?".to_owned(),
    });
    desk.apply(100, &asks);
    assert!(matches!(
        desk.app.question(),
        Some(Question::Confirmation(_))
    ));
}

#[test]
fn an_approval_waits_out_a_draft_under_a_plans_offer_and_its_own_display() {
    let types = |desk: &mut Desk, ms| desk.types(ms, "ay");
    let pastes = |desk: &mut Desk, ms| {
        let pasted = desk.at(ms);
        desk.app.paste_at("ay", pasted);
    };
    let sends = |desk: &mut Desk, ms| {
        let sent = desk.press(ms, key(KeyCode::Enter));
        assert!(matches!(&sent, Some(Command::Submit(sent)) if sent.text == "ok"));
    };
    for (over, stays) in [
        (&types as &dyn Fn(&mut Desk, u64), true),
        (&pastes, true),
        (&sends, false),
    ] {
        // Whether the terminal's loop looks again before the second is up.
        for looks in [true, false] {
            let mut desk = Desk::new(View::Normal);
            let plan = Command::Plan(crate::command::plan_prompt("fix it"));
            assert_eq!(submit(&mut desk.app, "/plan fix it"), Some(plan));
            desk.types(1_000, "ok");
            desk.asks(1_100, CHILD, "make deploy");
            desk.apply(1_200, &turn_finished(TurnEnd::Completed));
            let offer = desk.app.question();
            assert!(matches!(offer, Some(Question::Confirmation(_))));
            let mut displayed = offer;

            over(&mut desk, 1_500);
            assert_eq!(desk.app.question(), offer.filter(|_| stays));
            if looks {
                assert!(!desk.opens(2_499));
                block_unseen(&mut desk.app, &mut displayed);
                assert!(!desk.app.answers_blocked(), "typing goes on");
            }
            assert!(desk.opens(2_500));
            block_unseen(&mut desk.app, &mut displayed);
            let blocked = desk.app.answers_blocked();
            assert!(blocked, "not yet displayed");
            let early = desk.at(2_500);
            let yes = key(KeyCode::Char('y'));
            assert_eq!(desk.app.key_answering(yes, blocked, early), None);
            assert_eq!(desk.app.question(), Some(question(CHILD)));

            desk.app.block_answers(false);
            assert_eq!(
                desk.press(2_600, yes),
                Some(answer(CHILD, PromptAnswer::Yes))
            );
            assert_eq!(desk.app.question(), offer.filter(|_| stays), "it's back");
        }
    }
}
