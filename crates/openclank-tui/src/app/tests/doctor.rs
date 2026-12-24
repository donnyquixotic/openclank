use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use openclank_core::redact::Redactor;

use ratatui::style::{Color, Modifier, Style};

use super::super::doctor::DEADLINE;
use super::*;
use crate::testing::texts;

const REPORT: [&str; 4] = [
    "ok    sandbox              works: bubblewrap",
    "note  clipboard            no clipboard program: install xclip or xsel",
    "fail  endpoint ollama      nothing is listening at 127.0.0.1:11434",
    "1 failed: endpoint ollama",
];

/// An interface whose `/doctor` waits on the receiver given back, the
/// first run's; the sender reports.
fn doctor(app: App) -> (App, Sender<Vec<String>>) {
    let (sender, lines) = mpsc::channel();
    let lines = Cell::new(Some(lines));
    (app.with_doctor(move || lines.take().unwrap()), sender)
}

/// The checking line drawn at `now`, if it shows.
fn checking(app: &App, now: Instant) -> Option<String> {
    let rows = app.doctor_rows(now)?;
    Some(texts(&rows, 80).concat().trim_end().to_owned())
}

#[test]
fn doctor_shows_a_moving_checking_line_then_the_report_as_one_block_and_sends_nothing() {
    let (mut app, sender) = doctor(app());
    assert_eq!(submit(&mut app, "/doctor"), None);
    assert_eq!(finished(&mut app), Vec::<String>::new());
    assert!(screen(&app).contains("esc to stop"), "{}", screen(&app));
    let since = app.doctor_since().unwrap();
    let at = |seconds| checking(&app, since + Duration::from_secs(seconds));
    assert_eq!(at(0).unwrap(), "Checking.   esc to stop");
    assert_eq!(at(1).unwrap(), "Checking..  esc to stop");
    assert_eq!(at(2).unwrap(), "Checking... esc to stop");
    assert_eq!(at(3).unwrap(), "Checking.   esc to stop");
    // The screen redraws on the tick of anything running, the dots with it.
    let later = since + Duration::from_secs(1);
    assert_eq!(app.running_time(later), Some(Duration::from_secs(1)));
    assert!(!app.refresh_doctor(since), "nothing has arrived");
    sender.send(REPORT.map(str::to_owned).to_vec()).unwrap();
    assert!(app.refresh_doctor(since));
    assert_eq!(checking(&app, since), None, "the line is gone");
    assert_eq!(finished(&mut app), REPORT);
}

#[test]
fn a_report_that_does_not_arrive_by_the_deadline_ends_in_a_line_saying_so() {
    let (mut app, _sender) = doctor(app());
    assert_eq!(submit(&mut app, "/doctor"), None);
    let since = app.doctor_since().unwrap();
    assert!(!app.refresh_doctor(since + DEADLINE.saturating_sub(Duration::from_millis(1))));
    assert!(app.refresh_doctor(since + DEADLINE));
    assert_eq!(checking(&app, since + DEADLINE), None);
    assert_eq!(finished(&mut app), ["Doctor didn't finish in 20 s."]);
}

#[test]
fn esc_drops_the_report_on_its_way_before_it_stops_a_turn() {
    let (mut app, sender) = doctor(app());
    app.apply(&turn_started());
    assert_eq!(submit(&mut app, "/doctor"), None);
    let since = app.doctor_since().unwrap();
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(checking(&app, since), None);
    assert!(
        sender.send(Vec::new()).is_err(),
        "nothing waits for the report"
    );
    assert!(!app.refresh_doctor(since + DEADLINE));
    assert_eq!(finished(&mut app), Vec::<String>::new());
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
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
    assert_eq!(finished(&mut app), ["Doctor stopped before it finished."]);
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
        ["ok    hook Stop            `notify --token [REDACTED:credential]`"]
    );
}

/// Each span of the report drawn from `lines`, with its style, a list a
/// line.
fn drawn_report(lines: &[&str]) -> Vec<Vec<(String, Style)>> {
    let (mut app, sender) = doctor(app());
    assert_eq!(submit(&mut app, "/doctor"), None);
    let lines = lines.iter().map(|&line| line.to_owned()).collect();
    sender.send(lines).unwrap();
    assert!(app.refresh_doctor(Instant::now()));
    app.take_finished(80)
        .into_iter()
        .map(|line| {
            line.spans
                .into_iter()
                .map(|span| (span.content.into_owned(), span.style))
                .collect()
        })
        .collect()
}

#[test]
fn a_reports_status_words_are_coloured_and_its_text_is_ordinary_but_for_what_failed() {
    let drawn = drawn_report(&REPORT);
    let plain = Style::new();
    let red = plain.fg(Color::Red);
    let styles: Vec<[(&str, Style); 2]> = vec![
        [
            ("ok", plain.fg(Color::Green)),
            ("    sandbox              works: bubblewrap", plain),
        ],
        [
            ("note", plain.add_modifier(Modifier::DIM)),
            (
                "  clipboard            no clipboard program: install xclip or xsel",
                plain,
            ),
        ],
        [
            ("fail", red.bold()),
            (
                "  endpoint ollama      nothing is listening at 127.0.0.1:11434",
                red,
            ),
        ],
        [("1", red.bold()), (" failed: endpoint ollama", red.bold())],
    ];
    let expected: Vec<Vec<(String, Style)>> = styles
        .into_iter()
        .map(|line| line.map(|(text, style)| (text.to_owned(), style)).to_vec())
        .collect();
    assert_eq!(drawn, expected);
}

#[test]
fn a_report_in_which_nothing_failed_ends_in_ordinary_text() {
    let drawn = drawn_report(&[REPORT[0], REPORT[1], "Nothing failed."]);
    let last = drawn.last().unwrap();
    assert!(
        last.iter().all(|(_, style)| *style == Style::new()),
        "{last:?}"
    );
}
