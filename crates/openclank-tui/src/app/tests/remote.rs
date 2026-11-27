//! `/remote`: turning remote on with the relay's line, its panel, and the
//! status line.

use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::remote::{Remote, RemoteState};

/// The lines each turn-on was given, `None` for none.
type Asked = Rc<RefCell<Vec<Option<String>>>>;

/// A remote that keeps what it was asked, and takes a line of `good`.
#[derive(Default)]
struct Fake {
    asked: Asked,
    state: Rc<RefCell<RemoteState>>,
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
fn remote_alone_while_its_on_opens_its_panel_which_turns_it_off() {
    let (mut app, asked, _) = with_fake();
    submit(&mut app, "/remote good");
    submit(&mut app, "/remote");
    assert_eq!(asked.borrow().len(), 1, "the panel turns nothing on");
    let shown = screen(&app);
    assert!(shown.contains("Turn off"), "{shown}");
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
