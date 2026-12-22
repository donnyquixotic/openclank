use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use openclank_core::redact::Redactor;

use super::super::doctor::DEADLINE;
use super::*;

const REPORT: [&str; 2] = [
    "ok    model                echo/echo, built in, offline and free",
    "note  sandbox              works: bubblewrap",
];

/// An interface whose `/doctor` waits on the receiver given back, the
/// first run's; the sender reports.
fn doctor(app: App) -> (App, Sender<Vec<String>>) {
    let (sender, lines) = mpsc::channel();
    let lines = Cell::new(Some(lines));
    (app.with_doctor(move || lines.take().unwrap()), sender)
}

#[test]
fn doctor_says_it_is_checking_then_shows_the_report_as_one_note_and_sends_nothing() {
    let (mut app, sender) = doctor(app());
    assert_eq!(submit(&mut app, "/doctor"), None);
    assert_eq!(finished(&mut app), ["Checking…"]);
    assert!(!app.refresh_doctor(Instant::now()), "nothing has arrived");
    sender.send(REPORT.map(str::to_owned).to_vec()).unwrap();
    assert!(app.refresh_doctor(Instant::now()));
    assert_eq!(finished(&mut app), ["", REPORT[0], REPORT[1]]);
}

#[test]
fn a_report_that_does_not_arrive_by_the_deadline_ends_in_a_line_saying_so() {
    let (mut app, _sender) = doctor(app());
    let before = Instant::now();
    assert_eq!(submit(&mut app, "/doctor"), None);
    let after = Instant::now();
    assert!(!app.refresh_doctor(before + DEADLINE.saturating_sub(Duration::from_millis(1))));
    assert!(app.refresh_doctor(after + DEADLINE));
    assert_eq!(
        finished(&mut app),
        ["Checking…", "", "Doctor didn't finish in 20 s."]
    );
}

#[test]
fn a_second_doctor_while_one_runs_starts_nothing() {
    // Each run's sender is kept, so no report ever arrives.
    let runs = Rc::new(RefCell::new(Vec::new()));
    let started = Rc::clone(&runs);
    let mut app = app().with_doctor(move || {
        let (sender, lines): (_, Receiver<Vec<String>>) = mpsc::channel();
        started.borrow_mut().push(sender);
        lines
    });
    app.apply(&turn_started());
    assert_eq!(
        submit(&mut app, "/doctor"),
        None,
        "allowed while a turn runs"
    );
    assert_eq!(submit(&mut app, "/doctor"), None);
    assert_eq!(runs.borrow().len(), 1);
    assert!(
        screen(&app).contains("Doctor is still checking; its report comes here."),
        "{}",
        screen(&app)
    );
}

#[test]
fn a_doctor_that_stops_without_a_report_says_so_and_can_run_again() {
    let runs = Rc::new(Cell::new(0));
    let started = Rc::clone(&runs);
    let mut app = app().with_doctor(move || {
        started.set(started.get() + 1);
        // The sender goes at once, as when the report's thread dies.
        mpsc::channel::<Vec<String>>().1
    });
    assert_eq!(submit(&mut app, "/doctor"), None);
    assert!(app.refresh_doctor(Instant::now()));
    assert_eq!(
        finished(&mut app),
        ["Checking…", "", "Doctor stopped before it finished."]
    );
    assert_eq!(submit(&mut app, "/doctor"), None);
    assert_eq!(runs.get(), 2, "a later /doctor runs again");
}

#[test]
fn doctors_report_is_drawn_redacted_by_the_sessions_redactor() {
    let mut redactor = Redactor::new();
    redactor.add_key("mcp-token-0123456789").unwrap();
    let (mut app, sender) =
        doctor(App::new(Arc::new(redactor)).with_screen(crate::settings::Screen::Scrollback));
    assert_eq!(submit(&mut app, "/doctor"), None);
    sender
        .send(vec![
            "ok    hook Stop            `notify --token mcp-token-0123456789`".to_owned(),
        ])
        .unwrap();
    assert!(app.refresh_doctor(Instant::now()));
    assert_eq!(
        finished(&mut app),
        [
            "Checking…",
            "",
            "ok    hook Stop            `notify --token [REDACTED:credential]`"
        ]
    );
}
