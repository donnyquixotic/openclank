//! `/remote`: turning remote on with the relay's line, its panel, the
//! pairing question, and the status line.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use openclank_core::frontend::EventKind;

use super::delegation::{PARENT, asking};
use super::*;
use crate::remote::{Asking, Offered, PhoneScreen, Remote, RemoteState};
use crate::terminal::block_unseen;
use crate::testing::event;

/// The lines each turn-on was given, `None` for none.
type Asked = Rc<RefCell<Vec<Option<String>>>>;

/// A remote that keeps what it was asked, and takes a line of `good`.
#[derive(Default)]
struct Fake {
    asked: Asked,
    state: Rc<RefCell<RemoteState>>,
    pairs: Rc<RefCell<Pairs>>,
    /// What the codes asked for have made and not yet given.
    offered: Vec<Offered>,
    /// Why the code's page wasn't reached, which each code says after it.
    unreached: Rc<RefCell<Option<String>>>,
}

/// The fake's pairing: what it asks, what it was answered, and its phones.
#[derive(Default)]
struct Pairs {
    asking: Option<Asking>,
    /// Each answer, with the question it named.
    answers: Vec<(Asking, bool)>,
    phones: Vec<String>,
    problem: Option<String>,
}

impl Remote for Fake {
    fn turn_on(&mut self, line: Option<&str>) -> Result<(), String> {
        self.asked.borrow_mut().push(line.map(str::to_owned));
        if line == Some("good") {
            *self.state.borrow_mut() = RemoteState::Connecting;
            Ok(())
        } else {
            Err("Paste your relay's line after /remote.".to_owned())
        }
    }

    fn turn_off(&mut self) {
        *self.state.borrow_mut() = RemoteState::Off;
    }

    fn state(&self) -> RemoteState {
        *self.state.borrow()
    }

    fn offer(&mut self) -> Result<(), String> {
        self.offered.push(Offered::Link(
            "https://phone.example.com/#ab.cd.ef".to_owned(),
        ));
        self.offered
            .extend(self.unreached.borrow().clone().map(Offered::Said));
        Ok(())
    }

    fn offered(&mut self) -> Option<Offered> {
        (!self.offered.is_empty()).then(|| self.offered.remove(0))
    }

    fn problem(&self) -> Option<String> {
        self.pairs.borrow().problem.clone()
    }

    fn asking(&self) -> Option<Asking> {
        self.pairs.borrow().asking.clone()
    }

    fn answer(&mut self, asking: &Asking, yes: bool) {
        let mut pairs = self.pairs.borrow_mut();
        pairs.answers.push((asking.clone(), yes));
        if pairs.asking.as_ref() == Some(asking) {
            pairs.asking = None;
        }
    }

    fn phones(&self) -> Result<Vec<String>, String> {
        Ok(self.pairs.borrow().phones.clone())
    }

    fn forget(&mut self, phone: &str) -> Result<(), String> {
        self.pairs
            .borrow_mut()
            .phones
            .retain(|paired| paired != phone);
        Ok(())
    }

    fn phone(&self) -> Option<PhoneScreen> {
        None
    }

    fn show(&mut self, _attachment: u64, _update: openclank_noise::Update) -> u64 {
        0
    }

    fn events(&mut self) -> Vec<(u64, openclank_noise::Event)> {
        Vec::new()
    }

    fn confirm(&mut self, _attachment: u64, _number: u64) {}
}

/// The answers the fake was given, yes or no.
fn yeses(pairs: &Rc<RefCell<Pairs>>) -> Vec<bool> {
    pairs.borrow().answers.iter().map(|(_, yes)| *yes).collect()
}

/// An app whose fake remote is on, and the fake's pairing.
fn paired_app(phones: &[&str]) -> (App, Rc<RefCell<Pairs>>) {
    let fake = Fake::default();
    let pairs = Rc::clone(&fake.pairs);
    pairs.borrow_mut().phones = phones.iter().map(|&phone| phone.to_owned()).collect();
    let mut app = app().with_remote(Box::new(fake));
    submit(&mut app, "/remote good");
    (app, pairs)
}

#[test]
fn turning_remote_on_shows_a_qr_code_alone_and_its_panel_shows_another_and_forgets_a_phone() {
    let (mut app, pairs) = paired_app(&["Pixel 9", "iPad"]);
    let said_first = said(&mut app);
    assert!(
        said_first.contains("▀▀▀▀"),
        "the code is drawn: {said_first}"
    );
    assert!(
        said_first.contains("good for five minutes and"),
        "{said_first}"
    );
    assert!(!screen(&app).contains("Turn off"), "no panel");
    submit(&mut app, "/remote");
    assert!(said(&mut app).contains("▀▀▀▀"), "a new code");
    let shown = screen(&app);
    assert!(
        shown.contains("❯ Keep remote on")
            && shown.contains("Forget Pixel 9")
            && shown.contains("Forget iPad")
            && shown.contains("Turn off"),
        "{shown}"
    );
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert_eq!(pairs.borrow().phones, ["Pixel 9"]);
    let said = said(&mut app);
    assert!(said.contains("Forgot iPad"), "{said}");
}

#[test]
fn a_code_whose_page_this_computer_couldnt_reach_says_so_after_it() {
    let fake = Fake::default();
    *fake.unreached.borrow_mut() = Some("This computer couldn't open the page.".to_owned());
    let mut app = app().with_remote(Box::new(fake));
    submit(&mut app, "/remote good");
    let said = said(&mut app);
    let code = said.find("good for five minutes").unwrap();
    let unreached = said.find("couldn't open the page").unwrap();
    assert!(code < unreached, "{said}");
}

#[test]
fn a_phone_that_paired_is_asked_about_once_starting_on_no_and_closing_the_question_is_a_no() {
    let (mut app, pairs) = paired_app(&[]);
    let asking = Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    };
    pairs.borrow_mut().asking = Some(asking.clone());
    assert!(app.refresh_remote());
    let shown = screen(&app);
    assert!(
        shown.contains("Pair the phone \"Pixel 9\"? Pair it only if it shows 0427."),
        "{shown}"
    );
    app.key(key(KeyCode::Enter));
    assert_eq!(yeses(&pairs), [false], "Enter alone pairs nobody");
    app.refresh_remote();
    pairs.borrow_mut().asking = Some(asking.clone());
    app.refresh_remote();
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Enter));
    assert_eq!(yeses(&pairs), [false, true]);
    app.refresh_remote();
    assert!(!screen(&app).contains("Pair the phone"));
    pairs.borrow_mut().asking = Some(asking);
    app.refresh_remote();
    app.key(key(KeyCode::Esc));
    assert_eq!(yeses(&pairs), [false, true, false]);
    // A question the phone took back closes.
    pairs.borrow_mut().asking = Some(Asking {
        phone: "iPad".to_owned(),
        code: "1111".to_owned(),
        key: [0; 32],
    });
    app.refresh_remote();
    pairs.borrow_mut().asking = None;
    app.refresh_remote();
    assert!(!screen(&app).contains("Pair the phone"));
    assert_eq!(yeses(&pairs), [false, true, false]);
}

#[test]
fn a_connected_phone_shows_on_the_status_line() {
    let (mut app, asked, state) = with_fake();
    submit(&mut app, "/remote good");
    assert_eq!(asked.borrow().len(), 1);
    *state.borrow_mut() = RemoteState::Attached;
    app.refresh_remote();
    let shown = screen(&app);
    assert!(shown.contains("remote, phone connected"), "{shown}");
}

/// What the transcript has said, as written above the viewport.
fn said(app: &mut App) -> String {
    finished(app).join("\n")
}

fn with_fake() -> (App, Asked, Rc<RefCell<RemoteState>>) {
    let fake = Fake::default();
    let (asked, state) = (Rc::clone(&fake.asked), Rc::clone(&fake.state));
    (app().with_remote(Box::new(fake)), asked, state)
}

#[test]
fn remote_asks_for_the_relays_line_until_it_has_one_and_then_shows_on_the_status_line() {
    let (mut app, asked, state) = with_fake();
    assert_eq!(submit(&mut app, "/remote"), None);
    let said = said(&mut app);
    assert!(said.contains("Paste your relay's line"), "{said}");
    assert_eq!(submit(&mut app, "/remote good"), None);
    assert_eq!(*asked.borrow(), [None, Some("good".to_owned())]);
    let shown = screen(&app);
    assert!(shown.contains("remote connecting"), "{shown}");
    *state.borrow_mut() = RemoteState::Unreachable;
    assert!(app.refresh_remote());
    assert!(!app.refresh_remote(), "nothing changed since");
    let shown = screen(&app);
    assert!(shown.contains("Remote: can't reach the relay"), "{shown}");
}

#[test]
fn remote_alone_while_its_on_opens_its_panel_which_keeps_it_on_unless_turn_off_is_chosen() {
    let (mut app, asked, _) = with_fake();
    submit(&mut app, "/remote good");
    submit(&mut app, "/remote");
    assert_eq!(asked.borrow().len(), 1, "the panel turns nothing on");
    let shown = screen(&app);
    assert!(shown.contains("Turn off"), "{shown}");
    app.key(key(KeyCode::Enter));
    assert!(screen(&app).contains("remote connecting"), "kept on");
    submit(&mut app, "/remote");
    app.key(key(KeyCode::Esc));
    assert!(
        screen(&app).contains("remote connecting"),
        "closed, kept on"
    );
    submit(&mut app, "/remote");
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let shown = screen(&app);
    assert!(!shown.contains("remote"), "{shown}");
}

#[test]
fn without_a_configuration_folder_remote_says_why_it_cant_be() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/remote good"), None);
    let said = said(&mut app);
    assert!(said.contains("configuration folder"), "{said}");
}

#[test]
fn remote_turned_on_at_the_start_shows_at_once() {
    let (mut app, asked, _) = with_fake();
    app.start_remote();
    assert_eq!(*asked.borrow(), [None]);
    let said = said(&mut app);
    assert!(said.contains("Paste your relay's line"), "{said}");
}

#[test]
fn remote_alone_takes_a_moved_remote_back_and_after_a_refusal_asks_for_the_line_again() {
    let (mut app, asked, state) = with_fake();
    *state.borrow_mut() = RemoteState::Moved;
    app.refresh_remote();
    submit(&mut app, "/remote");
    assert_eq!(*asked.borrow(), [None], "taken back with the kept settings");
    *state.borrow_mut() = RemoteState::Refused;
    app.refresh_remote();
    submit(&mut app, "/remote");
    assert_eq!(asked.borrow().len(), 1, "nothing is turned on");
    let said = said(&mut app);
    assert!(
        said.contains("refused this computer. Paste its line again"),
        "{said}"
    );
    assert!(!screen(&app).contains("Turn off"));
}

#[test]
fn a_relays_line_goes_to_no_history_no_session_and_off_the_screen() {
    struct Kept(Rc<RefCell<Vec<String>>>);
    impl crate::settings::Prompts for Kept {
        fn keep(&self, text: &str) -> Result<(), String> {
            self.0.borrow_mut().push(text.to_owned());
            Ok(())
        }
    }
    let kept = Rc::new(RefCell::new(Vec::new()));
    let (app, _, _) = with_fake();
    let mut app = app.with_prompts(Box::new(Kept(Rc::clone(&kept))), Vec::new());
    submit(&mut app, "hello");
    let line = format!("/remote https://phone.example.com {}", "ab".repeat(32));
    assert_eq!(submit(&mut app, &line), None, "nothing goes to the session");
    let shown = screen(&app);
    assert!(
        !shown.contains("abab"),
        "the line leaves the screen: {shown}"
    );
    assert!(!said(&mut app).contains("abab"));
    assert_eq!(*kept.borrow(), ["hello"]);
    app.key(key(KeyCode::Up));
    let shown = screen(&app);
    assert!(shown.contains("❯ hello"), "Up goes past the line: {shown}");
    assert!(!shown.contains("abab"), "{shown}");
}

#[test]
fn a_key_typed_before_the_pairing_question_appeared_cannot_answer_it() {
    let (mut app, pairs) = paired_app(&[]);
    pairs.borrow_mut().asking = Some(Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    });
    let before = app.question();
    app.refresh_remote();
    let asked = app.question();
    assert!(
        matches!(asked, Some(crate::app::Question::Pairing(_))) && asked != before,
        "{asked:?}"
    );
    app.block_answers(true);
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert_eq!(yeses(&pairs), Vec::<bool>::new());
    app.block_answers(false);
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Enter));
    assert_eq!(yeses(&pairs), [true]);
}

#[test]
fn a_phone_that_wasnt_paired_says_why_on_the_status_line_and_in_the_panel() {
    let (mut app, pairs) = paired_app(&[]);
    let why = "Remote: Pixel 9 wasn't paired: phones.toml: Is a directory";
    pairs.borrow_mut().problem = Some(why.to_owned());
    assert!(app.refresh_remote());
    let shown = screen(&app);
    assert!(shown.contains("Pixel 9 wasn't paired"), "{shown}");
    submit(&mut app, "/remote");
    let shown = screen(&app);
    assert!(shown.contains(why), "{shown}");
}

#[test]
fn a_pairing_question_shows_over_the_open_panel_and_enter_answers_it_leaving_remote_on() {
    let (mut app, pairs) = paired_app(&[]);
    submit(&mut app, "/remote");
    assert!(screen(&app).contains("Turn off"));
    pairs.borrow_mut().asking = Some(Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    });
    app.refresh_remote();
    let shown = screen(&app);
    assert!(shown.contains("Pair the phone \"Pixel 9\""), "{shown}");
    // Enter answers the question, on its own no, not the panel's Turn off.
    app.key(key(KeyCode::Enter));
    assert_eq!(yeses(&pairs), [false]);
    app.refresh_remote();
    let shown = screen(&app);
    assert!(
        shown.contains("Turn off") && shown.contains("remote connecting"),
        "the panel is back and remote is on: {shown}"
    );
}

#[test]
fn a_pairing_question_shows_over_a_question_already_open_which_comes_back_after() {
    let (mut app, pairs) = paired_app(&[]);
    // A plan finishing asks whether to accept it.
    app.planning = true;
    app.apply(&turn_finished(TurnEnd::Completed));
    assert!(screen(&app).contains("Accept the plan?"));
    pairs.borrow_mut().asking = Some(Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    });
    app.refresh_remote();
    let shown = screen(&app);
    assert!(
        shown.contains("Pair the phone") && !shown.contains("Accept the plan?"),
        "{shown}"
    );
    let pairing = app.question();
    app.key(key(KeyCode::Esc));
    assert_eq!(yeses(&pairs), [false]);
    app.refresh_remote();
    assert!(
        screen(&app).contains("Accept the plan?"),
        "the plan's question is back"
    );
    let plan = app.question();
    assert!(
        matches!(plan, Some(crate::app::Question::Confirmation(_))) && plan != pairing,
        "as a new question, which keys typed before it can't answer: {plan:?}"
    );
}

#[test]
fn a_question_that_opens_under_the_pairing_question_is_new_once_that_closes() {
    let (mut app, pairs) = paired_app(&[]);
    pairs.borrow_mut().asking = Some(Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    });
    app.refresh_remote();
    let pairing = app.question();
    // A plan finishes behind it.
    app.planning = true;
    app.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(
        app.question(),
        pairing,
        "the pairing question keeps the keys"
    );
    app.key(key(KeyCode::Enter));
    assert_eq!(yeses(&pairs), [false]);
    app.refresh_remote();
    let plan = app.question();
    assert!(
        matches!(plan, Some(crate::app::Question::Confirmation(_))) && plan != pairing,
        "{plan:?}"
    );
    app.block_answers(true);
    assert_eq!(app.key(key(KeyCode::Enter)), None, "a buffered Enter waits");
    assert!(screen(&app).contains("Review the display above."));
}

#[test]
fn enter_answers_the_phone_that_was_shown_not_the_one_that_took_its_place() {
    let (mut app, pairs) = paired_app(&[]);
    let phone = |code: &str, key: u8| Asking {
        phone: "Pixel 9".to_owned(),
        code: code.to_owned(),
        key: [key; 32],
    };
    pairs.borrow_mut().asking = Some(phone("0427", 1));
    app.refresh_remote();
    // Another phone takes its place before the screen is refreshed.
    pairs.borrow_mut().asking = Some(phone("9981", 2));
    app.key(key(KeyCode::Enter));
    assert_eq!(pairs.borrow().answers, [(phone("0427", 1), false)]);
    app.refresh_remote();
    let shown = screen(&app);
    assert!(shown.contains("Pair it only if it shows 9981."), "{shown}");
    assert_eq!(pairs.borrow().answers.len(), 1, "nothing more was answered");
}

/// The offer to accept a plan open and displayed in `app`, over the draft
/// "hold on".
fn offered(app: &mut App) -> Option<crate::app::Question> {
    app.planning = true;
    app.paste("hold on");
    app.apply(&turn_finished(TurnEnd::Completed));
    app.question()
}

fn asks_to_pair(app: &mut App, pairs: &Rc<RefCell<Pairs>>) {
    pairs.borrow_mut().asking = Some(Asking {
        phone: "Pixel 9".to_owned(),
        code: "0427".to_owned(),
        key: [0; 32],
    });
    app.refresh_remote();
}

/// An approval, asked a second after the last key.
fn asks_approval(app: &mut App) {
    app.apply(&turn_started());
    let later = Instant::now() + Duration::from_secs(1);
    for event in asking(PARENT, "make") {
        app.apply_at(&event, later);
    }
}

#[test]
fn a_question_over_the_offer_or_in_its_place_is_blocked_until_displayed() {
    type Opens = fn(&mut App, &Rc<RefCell<Pairs>>);
    let cases: [(Opens, bool); 4] = [
        (|_, _| {}, false),
        (|app, _| asks_approval(app), true),
        (
            |app, _| {
                app.apply(&event(EventKind::UndoAsks {
                    turn: 2,
                    text: "Undo turn 2?".to_owned(),
                }));
            },
            true,
        ),
        (asks_to_pair, true),
    ];
    for (at, (opens, blocks)) in cases.into_iter().enumerate() {
        for sent in [false, true] {
            let (mut app, pairs) = paired_app(&[]);
            let mut displayed = offered(&mut app);
            app.key(key(KeyCode::Char('k')));
            if sent {
                assert!(app.key(key(KeyCode::Enter)).is_some());
                assert_eq!(app.question(), None, "sending closed the offer");
            } else {
                assert_eq!(app.question(), displayed, "typing left it");
            }
            opens(&mut app, &pairs);
            block_unseen(&mut app, &mut displayed);
            assert_eq!(app.answers_blocked(), blocks, "case {at}, sent: {sent}");
        }
    }
}

#[test]
fn a_draft_sent_past_what_covers_the_offer_closes_it_and_not_what_covers_it() {
    for pairing in [false, true] {
        let (mut app, pairs) = paired_app(&[]);
        offered(&mut app);
        if pairing {
            asks_to_pair(&mut app, &pairs);
        } else {
            asks_approval(&mut app);
        }
        let mut displayed = app.question();
        let sent = app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL));
        assert!(matches!(sent, Some(Command::Submit(_))), "{sent:?}");
        assert!(app.picker.is_none(), "pairing: {pairing}");
        block_unseen(&mut app, &mut displayed);
        assert!(!app.answers_blocked(), "it was already displayed");
        assert_eq!(app.question(), displayed);
    }
}
