use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use super::*;
use crate::resume::{Resumable, Sessions};

/// Sessions read from a list, with those numbered in `held` open in
/// another terminal, and the one open here claimed once `claimed` says.
#[derive(Default)]
struct Folder {
    listed: Vec<Resumable>,
    held: Vec<usize>,
    claimed: Rc<Cell<bool>>,
}

impl Sessions for Folder {
    fn list(&self) -> std::io::Result<Vec<Resumable>> {
        Ok(self.listed.clone())
    }

    fn held(&self, id: SessionId) -> bool {
        self.held.iter().any(|&number| id == session_id(number))
    }

    fn claimed(&self) -> bool {
        self.claimed.get()
    }
}

fn session_id(number: usize) -> SessionId {
    format!("019a6d0e-7c00-7000-8000-{number:012}")
        .parse()
        .unwrap()
}

/// Sessions 1 to 20, last used first, each `number` hours ago up to a
/// week, then on 12 November 2026; session 2 began with `/plan`, and
/// sessions 1 and 3 have a last message apart from their first.
fn sessions() -> Vec<Resumable> {
    let plan = format!(
        "{}\n\nThe task: try a queue in place of the retry loop",
        crate::command::plan_prompt("x")
            .split("\n\nThe task: ")
            .next()
            .unwrap()
    );
    let firsts = [
        "fix the retry test that fails on Windows",
        &plan,
        "continue",
        "add jitter to the retry backoff",
    ];
    (1..=20)
        .map(|number| {
            let used = if number < 10 {
                SystemTime::now() - Duration::from_secs(3600 * (number as u64 * 24 - 22))
            } else {
                SystemTime::UNIX_EPOCH + Duration::from_hours(498_456)
            };
            Resumable {
                id: session_id(number),
                used: Some(used),
                first: firsts
                    .get(number - 1)
                    .map_or_else(|| format!("task {number}"), |&first| first.to_owned()),
                last: match number {
                    1 => Some("now run the tests on Windows too".to_owned()),
                    3 => Some("now run clippy and open the pull request".to_owned()),
                    _ => None,
                },
                fork: false,
            }
        })
        .collect()
}

fn folder() -> App {
    app().with_sessions(Box::new(Folder {
        listed: sessions(),
        ..Folder::default()
    }))
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
}

#[test]
fn typing_narrows_the_list_by_first_or_last_message_whatever_the_case() {
    let mut app = folder();
    assert_eq!(submit(&mut app, "/resume"), None);
    let all = screen(&app);
    assert!(
        all.contains("❯  1  2h ago   fix the retry test that fails on Windows"),
        "{all}"
    );
    assert!(
        all.contains("   2  1d ago   /plan try a queue in place of the retry loop"),
        "{all}"
    );
    let tall = format!("{:?}", drawn(&app, 80, 24).0);
    assert!(tall.contains("  10  12 Nov   task 10"), "{tall}");
    typed(&mut app, "RETRY");
    let narrowed = screen(&app);
    assert!(
        narrowed.contains("Resume a session, last used first · 3 of 20 match"),
        "{narrowed}"
    );
    assert!(narrowed.contains("Filter: RETRY"), "{narrowed}");
    assert!(narrowed.contains("   4  3d ago   add jitter"), "{narrowed}");
    assert!(!narrowed.contains("continue"), "{narrowed}");
    for _ in 0.."RETRY".len() {
        app.key(key(KeyCode::Backspace));
    }
    typed(&mut app, "clippy");
    let by_last = screen(&app);
    assert!(by_last.contains("❯  3  2d ago   continue"), "{by_last}");
    assert!(
        by_last.contains("Last message: now run clippy and open the pull request"),
        "{by_last}"
    );
    typed(&mut app, "x");
    assert!(
        screen(&app).contains("No session matches"),
        "{}",
        screen(&app)
    );
    assert_eq!(app.key(key(KeyCode::Enter)), None, "nothing to pick");
    app.key(key(KeyCode::Backspace));
    assert_eq!(app.key(key(KeyCode::Enter)), Some(Command::Quit));
    assert_eq!(app.next(), Some(&crate::Next::Resume(session_id(3))));
}

#[test]
fn esc_closes_the_list_and_keeps_the_draft() {
    let mut app = folder();
    app.paste("half a thought");
    // The phone sends `/resume` past the draft, as Enter would send it.
    assert_eq!(app.submit("/resume".to_owned()), None);
    typed(&mut app, "ret");
    app.paste("ry");
    assert!(screen(&app).contains("Filter: retry"), "{}", screen(&app));
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(
        !screen(&app).contains("Resume a session"),
        "{}",
        screen(&app)
    );
    assert_eq!(app.input.text().0, "half a thought");
    assert_eq!(app.next(), None);
}

#[test]
fn ctrl_t_closes_the_list_and_its_filter_for_tasks_which_take_the_keys() {
    use super::delegation::{CHILD, id, in_background};
    let mut app = folder();
    app.apply(&in_background(CHILD, "explorer-1"));
    assert_eq!(submit(&mut app, "/resume"), None);
    typed(&mut app, "retry");
    assert_eq!(app.key(ctrl('t')), None);
    assert!(app.picker.is_none(), "the list and its filter are gone");
    assert!(app.tasks.is_some());
    assert_eq!(
        app.key(key(KeyCode::Char('x'))),
        Some(Command::StopAgent(id(CHILD))),
        "x stops the agent selected in /tasks"
    );
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(
        app.picker.is_none() && app.tasks.is_none(),
        "nothing reopens"
    );
}

#[test]
fn a_number_picks_from_the_list_last_opened_and_keeps_its_numbers_while_filtering() {
    let mut app = folder();
    assert_eq!(submit(&mut app, "/resume 21"), None);
    assert_eq!(
        finished(&mut app),
        ["there's no session 21; /resume alone lists this folder's others"]
    );
    assert_eq!(submit(&mut app, "/resume"), None);
    typed(&mut app, "task 6");
    assert!(screen(&app).contains("❯  6  "), "{}", screen(&app));
    app.key(key(KeyCode::Esc));
    assert!(app.picker.is_some(), "Esc cleared the filter, not the list");
    assert!(
        !screen(&app).contains("Filter: task"),
        "Esc cleared the filter"
    );
    assert!(screen(&app).contains("❯  1  "), "{}", screen(&app));
    app.key(key(KeyCode::Esc));
    assert!(app.picker.is_none(), "Esc again closed the list");
    assert_eq!(submit(&mut app, "/resume 6"), Some(Command::Quit));
    assert_eq!(app.next(), Some(&crate::Next::Resume(session_id(6))));
}

#[test]
fn a_folder_without_other_sessions_says_so() {
    let mut alone = app_alone();
    assert_eq!(submit(&mut alone, "/resume"), None);
    assert_eq!(finished(&mut alone), ["no other session in this folder"]);
}

fn app_alone() -> App {
    app().with_sessions(Box::new(Folder::default()))
}

#[test]
fn the_list_fits_80_by_24_and_44_by_14() {
    for (width, height) in [(80, 24), (44, 14)] {
        let mut app = folder();
        assert_eq!(submit(&mut app, "/resume"), None);
        typed(&mut app, "retry");
        let (backend, _) = drawn(&app, width, height);
        assert_snapshot!(format!("resume_{width}x{height}"), backend);
    }
}

#[test]
fn a_confirmation_that_opens_replaces_the_list_and_takes_the_keys() {
    let mut app = folder();
    assert!(matches!(
        submit(&mut app, "/plan add a flag"),
        Some(Command::Plan(_))
    ));
    assert_eq!(submit(&mut app, "/resume"), None);
    app.apply(&turn_finished(TurnEnd::Completed));
    assert!(
        !screen(&app).contains("Resume a session"),
        "{}",
        screen(&app)
    );
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AcceptPlan { clear: false })
    );
    assert_eq!(app.next(), None);
}

#[test]
fn a_configured_key_typed_into_the_filter_is_drawn_redacted() {
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let mut app = App::new(Arc::new(redactor))
        .with_screen(crate::settings::Screen::Scrollback)
        .with_sessions(Box::new(Folder {
            listed: sessions(),
            ..Folder::default()
        }));
    assert_eq!(submit(&mut app, "/resume"), None);
    app.paste("abcdefgh-1234");
    let shown = screen(&app);
    assert!(!shown.contains("abcdefgh-1234"), "{shown}");
    assert!(shown.contains("Filter: [REDACTED"), "{shown}");
}

#[test]
fn a_session_open_in_another_terminal_is_taken_over_once_you_say_so() {
    let holding = || {
        app().with_sessions(Box::new(Folder {
            listed: sessions(),
            held: vec![1],
            ..Folder::default()
        }))
    };
    let mut app = holding();
    app.paste("half a thought");
    assert_eq!(app.submit("/resume".to_owned()), None);
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    let asked = screen(&app);
    assert!(
        asked.contains("That session is open in another terminal. Take it over?"),
        "{asked}"
    );
    assert!(matches!(
        app.question(),
        Some(crate::app::Question::Confirmation(_))
    ));
    app.block_answers(false);
    assert_eq!(app.key(key(KeyCode::Down)), None);
    assert_eq!(app.key(key(KeyCode::Enter)), None, "no stays here");
    assert_eq!((app.next(), app.input.text().0), (None, "half a thought"));
    assert_eq!(app.submit("/resume 2".to_owned()), Some(Command::Quit));
    assert_eq!(
        app.next(),
        Some(&crate::Next::Resume(session_id(2))),
        "not held"
    );
    let mut picked = holding();
    assert_eq!(submit(&mut picked, "/resume 1"), None);
    picked.block_answers(false);
    assert_eq!(picked.key(key(KeyCode::Enter)), Some(Command::Quit));
    assert_eq!(picked.next(), Some(&crate::Next::Resume(session_id(1))));
}

#[test]
fn a_claim_counts_on_the_session_open_here_unless_another_opens_next() {
    let claimed = Rc::new(Cell::new(false));
    let mut app = app().with_sessions(Box::new(Folder {
        claimed: Rc::clone(&claimed),
        ..Folder::default()
    }));
    assert!(!app.claimed());
    claimed.set(true);
    assert!(app.claimed());
    assert_eq!(submit(&mut app, "/clear"), Some(Command::Quit));
    assert!(
        !app.claimed(),
        "a session ending to open another has nothing to hand over"
    );
}

#[test]
fn a_long_filter_takes_one_row_cut_to_the_width() {
    let mut app = folder();
    assert_eq!(submit(&mut app, "/resume"), None);
    app.paste(&"x".repeat(100));
    let shown = format!("{:?}", drawn(&app, 44, 14).0);
    let rows = shown.lines().filter(|row| row.contains("xxxx")).count();
    assert_eq!(rows, 1, "{shown}");
    assert!(shown.contains("No session matches"), "{shown}");
}
