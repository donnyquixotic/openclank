//! The phone's screen beside the desk's: the desk draws what it draws
//! without one, and a phone that attaches, or attaches again, is sent its
//! whole screen, drawn as the desk's would be at its size.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use openclank_core::frontend::{Command, PromptAnswer};
use openclank_core::record::{ApprovalRequested, RecordBody, Seq, ToolCall, TurnEnd};
use openclank_core::redact::{MARKER, Redactor};
use openclank_noise::event::{Code, Key};
use openclank_noise::{Event, Update};
use openclank_page::grid::Grid;
use ratatui::backend::{Backend, TestBackend};
use ratatui::buffer::{Buffer, Cell as BufferCell};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Size;

use super::{Attached, Phone, draw};
use crate::app::{App, Next};
use crate::remote::{Asking, Offered, PhoneScreen, Remote, RemoteState};
use crate::settings::Screen as Setting;
use crate::terminal::tests::Scripted;
use crate::terminal::{Screen, unblock};
use crate::testing::{delta, record, turn_finished, turn_started};

/// What the fake remote says and was sent.
#[derive(Default)]
struct Seen {
    phone: Option<PhoneScreen>,
    shown: Vec<(u64, Update)>,
    /// What the phone sends next, with its attachment.
    events: Vec<(u64, Event)>,
    /// The prompts said to be taken, with their attachment.
    confirmed: Vec<(u64, u64)>,
}

/// A remote with a phone connected, or none, as [`Seen::phone`] says.
struct Fake(Rc<RefCell<Seen>>);

impl Remote for Fake {
    fn turn_on(&mut self, _line: Option<&str>) -> Result<(), String> {
        Ok(())
    }

    fn turn_off(&mut self) {}

    fn state(&self) -> RemoteState {
        RemoteState::Attached
    }

    fn offer(&mut self) -> Result<(), String> {
        Err("no offer".to_owned())
    }

    fn offered(&mut self) -> Option<Offered> {
        None
    }

    fn asking(&self) -> Option<Asking> {
        None
    }

    fn answer(&mut self, _asking: &Asking, _yes: bool) {}

    fn problem(&self) -> Option<String> {
        None
    }

    fn phones(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn forget(&mut self, _phone: &str) -> Result<(), String> {
        Ok(())
    }

    fn phone(&self) -> Option<PhoneScreen> {
        self.0.borrow().phone
    }

    /// Numbers `update` after the last one sent to `attachment`, as remote
    /// does.
    fn show(&mut self, attachment: u64, mut update: Update) -> u64 {
        let mut seen = self.0.borrow_mut();
        let sent = seen.shown.iter().filter(|(to, _)| *to == attachment);
        update.number = u64::try_from(sent.count()).unwrap() + 1;
        seen.shown.push((attachment, update));
        seen.shown.last().unwrap().1.number
    }

    fn events(&mut self) -> Vec<(u64, Event)> {
        std::mem::take(&mut self.0.borrow_mut().events)
    }

    fn confirm(&mut self, attachment: u64, number: u64) {
        self.0.borrow_mut().confirmed.push((attachment, number));
    }
}

/// What a question shows while answers wait.
const PLACEHOLDER: &str = "Review the display above.";

const KEY: &str = "provider-key-0123456789";

/// An interface whose remote is `seen`, and whose keys are [`KEY`].
fn app(seen: &Rc<RefCell<Seen>>) -> App {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
    App::new(Arc::new(redactor)).with_remote(Box::new(Fake(Rc::clone(seen))))
}

/// The desk's fullscreen view, `width` by `height`, drawn once.
fn desk(app: &mut App, width: u16, height: u16) -> Screen<TestBackend> {
    let backend = TestBackend::new(width, height);
    let size = backend.size().unwrap();
    let mut screen = Screen::start(app, backend, size, 3, TestBackend::clone).unwrap();
    screen.draw(app, Instant::now()).unwrap();
    screen
}

fn rows(buffer: &Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    buffer
        .content
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(BufferCell::symbol)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// What the desk shows: its scrollback, then its screen.
fn desk_rows(screen: &Screen<TestBackend>) -> Vec<String> {
    let backend = screen.terminal.backend().inner();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    shown
}

/// The screen the page's own grid shows after `updates`, a row a line.
fn painted(updates: &[&Update]) -> Vec<String> {
    let mut grid = Grid::default();
    for update in updates {
        grid.apply(update);
    }
    (0..grid.height())
        .map(|y| {
            let row: String = grid.runs(y).into_iter().map(|run| run.text).collect();
            row.trim_end().to_owned()
        })
        .collect()
}

/// The updates sent to `attachment`, from its first.
fn sent(seen: &Rc<RefCell<Seen>>, attachment: u64) -> Vec<Update> {
    seen.borrow()
        .shown
        .iter()
        .filter(|(to, _)| *to == attachment)
        .map(|(_, update)| update.clone())
        .collect()
}

fn attach(seen: &Rc<RefCell<Seen>>, attachment: u64, width: u16, height: u16) {
    seen.borrow_mut().phone = Some(PhoneScreen {
        attachment,
        width,
        height,
    });
}

#[test]
fn with_a_phone_attached_the_desk_draws_what_it_draws_without_one() {
    for setting in [Setting::Fullscreen, Setting::Scrollback] {
        let (alone, beside) = (Rc::default(), Rc::default());
        let mut desk_alone = app(&alone).with_screen(setting);
        let mut desk_beside = app(&beside).with_screen(setting);
        attach(&beside, 1, 30, 12);
        let mut phone = None;
        for app in [&mut desk_alone, &mut desk_beside] {
            app.apply(&turn_started());
            app.apply(&delta(1, "paragraph 1\n\nparagraph 2\n\nstill stre"));
        }
        let mut screen_alone = desk(&mut desk_alone, 40, 12);
        let mut screen_beside = desk(&mut desk_beside, 40, 12);
        draw(&mut desk_beside, &mut phone, true).unwrap();

        for app in [&mut desk_alone, &mut desk_beside] {
            app.apply(&delta(1, "aming\n\nparagraph 3\n\nand on"));
        }
        draw(&mut desk_beside, &mut phone, true).unwrap();
        screen_alone.draw(&mut desk_alone, Instant::now()).unwrap();
        screen_beside
            .draw(&mut desk_beside, Instant::now())
            .unwrap();

        assert_ne!(
            sent(&beside, 1),
            Vec::new(),
            "the phone was sent its screen"
        );
        let shown = desk_rows(&screen_beside);
        assert!(
            shown.iter().any(|row| row == "paragraph 3"),
            "{setting:?}: {shown:?}"
        );
        assert_eq!(shown, desk_rows(&screen_alone), "{setting:?}");
    }
}

/// An interface mid-turn, its reply still arriving, with an approval
/// waiting.
fn approving(seen: &Rc<RefCell<Seen>>) -> App {
    let mut app = app(seen);
    app.apply(&turn_started());
    app.apply(&delta(1, "paragraph 1\n\nparagraph 2\n\nstill stre"));
    ask(&mut app);
    app
}

/// A command's approval opening in `app`.
fn ask(app: &mut App) {
    ask_because(app, "");
}

/// A command's approval opening in `app`, saying `reason`.
fn ask_because(app: &mut App, reason: &str) {
    ask_at(app, reason, Instant::now());
}

/// As [`ask_because`], asked at `now`.
fn ask_at(app: &mut App, reason: &str, now: Instant) {
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "command".to_owned(),
        args_display: String::new(),
    })));
    let requested = RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ cargo test".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: reason.to_owned(),
        call: 0,
    });
    app.apply_at(&record(requested), now);
}

#[test]
fn a_phone_that_attaches_mid_turn_or_again_is_sent_its_whole_screen() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    let mut phone = None;
    attach(&seen, 1, 30, 16);
    draw(&mut app, &mut phone, false).unwrap();
    // Drawn again with nothing changed, it sends nothing more.
    draw(&mut app, &mut phone, true).unwrap();
    let first = sent(&seen, 1);

    attach(&seen, 2, 30, 16);
    draw(&mut app, &mut phone, false).unwrap();
    let again = sent(&seen, 2);

    let expected = desk_rows(&desk(&mut approving(&Rc::default()), 30, 16));
    assert!(expected.iter().any(|row| row.contains("cargo test")));
    for updates in [&first, &again] {
        assert_eq!(updates.len(), 1);
        assert!(updates[0].whole);
        assert_eq!(painted(&updates.iter().collect::<Vec<_>>()), expected);
    }
}

#[test]
fn beside_a_desk_set_to_scrollback_the_phone_still_gets_the_fullscreen_view() {
    let streaming = |seen: &Rc<RefCell<Seen>>, setting| {
        let mut app = app(seen).with_screen(setting);
        app.apply(&turn_started());
        app.apply(&delta(1, "paragraph 1\n\nstill stre"));
        app
    };
    let seen = Rc::default();
    let mut app = streaming(&seen, Setting::Scrollback);
    let mut phone = None;
    attach(&seen, 1, 30, 16);

    draw(&mut app, &mut phone, false).unwrap();

    let expected = desk_rows(&desk(
        &mut streaming(&Rc::default(), Setting::Fullscreen),
        30,
        16,
    ));
    let shown = painted(&sent(&seen, 1).iter().collect::<Vec<_>>());
    assert_eq!(shown, expected);
    assert_eq!(
        shown
            .iter()
            .filter(|row| row.contains("still stre"))
            .count(),
        1,
        "the reply once: {shown:?}"
    );
}

#[test]
fn the_phones_screen_follows_its_own_size_and_is_sent_whole_at_a_new_one() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    let mut phone = None;
    attach(&seen, 1, 30, 16);
    draw(&mut app, &mut phone, false).unwrap();

    attach(&seen, 1, 24, 20);
    draw(&mut app, &mut phone, false).unwrap();

    let updates = sent(&seen, 1);
    let last = updates.last().unwrap();
    assert!(last.whole);
    assert_eq!((last.width, last.height), (24, 20));
    assert_eq!(
        painted(&[last]),
        desk_rows(&desk(&mut approving(&Rc::default()), 24, 20))
    );
}

#[test]
fn changes_after_the_whole_screen_paint_what_a_fresh_one_would() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 30, 12);
    app.apply(&turn_started());
    for text in ["日本語 🙂 ⚠", "\u{fe0f} ok\n\nwide x", "\n\nnarrow 本 ab"] {
        app.apply(&delta(1, text));
        draw(&mut app, &mut phone, true).unwrap();
    }

    let updates = sent(&seen, 1);
    assert!(updates.len() > 1);
    assert!(updates[1..].iter().all(|update| !update.whole));
    let mut fresh = None;
    attach(&seen, 2, 30, 12);
    draw(&mut app, &mut fresh, false).unwrap();
    assert_eq!(
        painted(&updates.iter().collect::<Vec<_>>()),
        painted(&sent(&seen, 2).iter().collect::<Vec<_>>())
    );
}

#[test]
fn a_provider_key_is_redacted_on_the_phones_screen() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 60, 12);
    app.paste(&format!("my key is {KEY}"));

    draw(&mut app, &mut phone, false).unwrap();

    let screen = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert!(screen.contains(MARKER), "{screen}");
    assert!(!screen.contains(KEY));
}

#[test]
fn the_phones_screen_goes_when_no_phone_is_connected() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone: Option<Attached> = None;
    attach(&seen, 1, 30, 12);
    draw(&mut app, &mut phone, false).unwrap();

    seen.borrow_mut().phone = None;
    draw(&mut app, &mut phone, true).unwrap();

    assert!(phone.is_none());
}

#[test]
fn the_blank_ratatui_hands_over_under_a_wide_symbols_second_half_is_left_out() {
    let mut backend = Phone::new(Size::new(4, 1));
    let mut emoji = BufferCell::default();
    emoji.set_symbol("\u{26a0}\u{fe0f}");
    let blank = BufferCell::default();
    let mut after = BufferCell::default();
    after.set_symbol("a");

    backend
        .draw(
            [
                (0, 0, &emoji),
                (1, 0, &blank),
                (2, 0, &after),
                (3, 0, &blank),
            ]
            .into_iter(),
        )
        .unwrap();
    backend.flush().unwrap();

    let cells = &backend.updates[0].cells;
    let placed: Vec<(u16, &str, bool)> = cells
        .iter()
        .map(|cell| (cell.x, cell.symbol.as_str(), cell.wide))
        .collect();
    assert_eq!(
        placed,
        [
            (0, "\u{26a0}\u{fe0f}", true),
            (2, "a", false),
            (3, " ", false)
        ]
    );
}

#[test]
fn a_question_that_opens_with_a_phone_attached_is_shown_whole_on_it_once_answers_go_through() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 16);
    let backend = Scripted::new(40, 16);
    let mut desk = Screen::start(&app, backend, Size::new(40, 16), 3, Scripted::clone).unwrap();
    let mut displayed = None;
    // As the loop does when a question opens: answers wait, and both
    // screens are drawn with them waiting.
    app.block_answers(true);
    desk.draw(&mut app, Instant::now()).unwrap();
    draw(&mut app, &mut phone, true).unwrap();
    let waiting = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert!(waiting.contains(PLACEHOLDER), "{waiting}");

    unblock(&mut app, &mut desk, &mut phone, &mut displayed).unwrap();

    let shown = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert!(!shown.contains(PLACEHOLDER), "{shown}");
    assert_eq!(displayed, app.question());
}

/// The phone sends `event` from `attachment`, and the session takes it in;
/// the commands it made.
fn send(
    app: &mut App,
    phone: &mut Option<Attached>,
    seen: &Rc<RefCell<Seen>>,
    attachment: u64,
    event: Event,
) -> Vec<Command> {
    seen.borrow_mut().events.push((attachment, event));
    super::input(app, phone).unwrap()
}

/// The phone's key `char`, sent after it drew update `seen`.
fn key(char: char, seen: u64) -> Event {
    Event::Key {
        key: Key {
            code: Code::Char(char),
            modifiers: 0,
        },
        seen,
    }
}

#[test]
fn a_prompt_from_the_phone_is_sent_as_typed_into_an_empty_input_and_said_taken() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 12);
    app.paste("a draft at the desk");
    draw(&mut app, &mut phone, false).unwrap();

    let commands = send(
        &mut app,
        &mut phone,
        &seen,
        1,
        Event::Prompt {
            number: 5,
            text: "fix the test".to_owned(),
        },
    );
    draw(&mut app, &mut phone, true).unwrap();

    assert!(
        matches!(&commands[..], [Command::Submit(submission)] if submission.text == "fix the test"),
        "{commands:?}"
    );
    let blank = send(
        &mut app,
        &mut phone,
        &seen,
        1,
        Event::Prompt {
            number: 6,
            text: " \n".to_owned(),
        },
    );
    assert_eq!(blank, Vec::new(), "a blank prompt sends nothing");
    assert_eq!(seen.borrow().confirmed, [(1, 5), (1, 6)]);
    let screen = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert!(screen.contains("a draft at the desk"), "{screen}");
}

#[test]
fn a_phone_key_answers_a_question_only_once_the_page_drew_an_update_showing_it() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 16);
    app.apply(&turn_started());
    draw(&mut app, &mut phone, false).unwrap();
    let before = sent(&seen, 1).last().unwrap().number;
    ask(&mut app);
    draw(&mut app, &mut phone, true).unwrap();
    let showing = sent(&seen, 1).last().unwrap().number;

    let early = send(&mut app, &mut phone, &seen, 1, key('y', before));
    let late = send(&mut app, &mut phone, &seen, 1, key('y', showing));

    assert!(showing > before);
    assert_eq!(
        early,
        Vec::new(),
        "typed before the question reached the phone"
    );
    assert!(
        matches!(
            &late[..],
            [Command::Answer {
                answer: PromptAnswer::Yes,
                ..
            }]
        ),
        "{late:?}"
    );
}

#[test]
fn a_key_typed_on_the_phone_holds_an_approval_from_both_screens() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 16);
    app.apply(&turn_started());
    draw(&mut app, &mut phone, false).unwrap();

    let before = Instant::now();
    let typed = send(&mut app, &mut phone, &seen, 1, key('o', u64::MAX));
    ask_at(&mut app, "", before);
    draw(&mut app, &mut phone, true).unwrap();
    let held = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    app.open_held(Instant::now() + Duration::from_secs(1));
    draw(&mut app, &mut phone, true).unwrap();
    let open = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");

    assert_eq!(typed, Vec::new());
    assert!(!held.contains("cargo test"), "{held}");
    assert!(open.contains("needs you"), "{open}");
}

#[test]
fn setup_sent_from_the_phone_is_refused_and_the_session_goes_on() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 60, 16);
    draw(&mut app, &mut phone, false).unwrap();

    let prompted = send(
        &mut app,
        &mut phone,
        &seen,
        1,
        Event::Prompt {
            number: 1,
            text: "/setup".to_owned(),
        },
    );
    let mut typed = Vec::new();
    for char in "/setup".chars() {
        typed.extend(send(&mut app, &mut phone, &seen, 1, key(char, 0)));
    }
    let enter = Event::Key {
        key: Key {
            code: Code::Enter,
            modifiers: 0,
        },
        seen: 0,
    };
    typed.extend(send(&mut app, &mut phone, &seen, 1, enter));
    draw(&mut app, &mut phone, true).unwrap();

    assert_eq!(prompted, Vec::new());
    assert_eq!(typed, Vec::new());
    assert_eq!(app.next(), None);
    let screen = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert_eq!(
        screen.matches("/setup asks for a key").count(),
        2,
        "{screen}"
    );
    // The same line typed at the desk ends the session for setup.
    app.paste("/setup");
    let desk = app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(desk, Some(Command::Quit));
    assert_eq!(app.next(), Some(&Next::Setup));
}

#[test]
fn a_session_opened_again_on_the_same_connection_takes_no_key_the_last_one_was_sent() {
    let seen = Rc::default();
    let mut first = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 16);
    first.apply(&turn_started());
    draw(&mut first, &mut phone, false).unwrap();
    first.apply(&delta(1, "an answer"));
    draw(&mut first, &mut phone, true).unwrap();
    let last = sent(&seen, 1).last().unwrap().number;
    // Sent once the first session had ended, and read by none.
    seen.borrow_mut().events.push((1, key('y', last)));

    // The same remote and connection, in the session opened next, with a
    // question open.
    let mut next = approving(&seen);
    let mut phone = None;
    draw(&mut next, &mut phone, false).unwrap();
    assert!(sent(&seen, 1).last().unwrap().number > last, "numbered on");
    assert_eq!(super::input(&mut next, &mut phone), None, "nothing queued");
    // Sent before the page drew this session's screen.
    let late = send(&mut next, &mut phone, &seen, 1, key('y', last));
    assert_eq!(late, Vec::new(), "the question wasn't shown then");
}

#[test]
fn what_an_earlier_connection_sent_is_dropped() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    let mut phone = None;
    attach(&seen, 2, 40, 16);
    draw(&mut app, &mut phone, false).unwrap();

    let commands = send(&mut app, &mut phone, &seen, 1, key('y', u64::MAX));
    let prompt = send(
        &mut app,
        &mut phone,
        &seen,
        1,
        Event::Prompt {
            number: 1,
            text: "hello".to_owned(),
        },
    );

    assert_eq!(commands, Vec::new());
    assert_eq!(prompt, Vec::new());
    assert_eq!(seen.borrow().confirmed, Vec::new());
}

#[test]
fn the_phone_scrolls_its_own_view_and_the_desk_stays_where_it_is() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let text: Vec<String> = (1..=30).map(|n| format!("paragraph {n}")).collect();
    app.apply(&turn_started());
    app.apply(&delta(1, &format!("{}\n\nnext", text.join("\n\n"))));
    let mut phone = None;
    attach(&seen, 1, 40, 12);
    let mut screen = desk(&mut app, 40, 12);
    draw(&mut app, &mut phone, false).unwrap();

    for _ in 0..3 {
        send(
            &mut app,
            &mut phone,
            &seen,
            1,
            Event::Scroll { down: false },
        );
    }
    draw(&mut app, &mut phone, true).unwrap();
    screen.draw(&mut app, Instant::now()).unwrap();

    let on_phone = painted(&sent(&seen, 1).iter().collect::<Vec<_>>());
    assert!(
        on_phone.iter().any(|row| row.contains("Jump to bottom")),
        "{on_phone:?}"
    );
    assert!(
        !desk_rows(&screen)
            .iter()
            .any(|row| row.contains("Jump to bottom"))
    );
}

#[test]
fn the_largest_screen_a_phone_gets_is_drawn_at_once() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    let mut phone = None;
    attach(&seen, 1, 500, 300);

    let started = Instant::now();
    draw(&mut app, &mut phone, false).unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    let last = sent(&seen, 1).pop().unwrap();
    assert_eq!((last.width, last.height), (500, 300));
}

/// The updates the page reads from what was sent: each message of each
/// update, as the channel carries it.
fn received(seen: &Rc<RefCell<Seen>>, attachment: u64) -> Vec<Update> {
    sent(seen, attachment)
        .iter()
        .flat_map(Update::to_messages)
        .map(|message| Update::from_bytes(&message).unwrap())
        .collect()
}

#[test]
fn a_question_in_the_last_part_of_a_split_update_isnt_answered_from_an_earlier_part() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let long = "x".repeat(400);
    let text: Vec<&str> = (0..300).map(|_| long.as_str()).collect();
    app.apply(&turn_started());
    app.apply(&delta(1, &format!("{}\n\nnext", text.join("\n\n"))));
    ask(&mut app);
    let mut phone = None;
    attach(&seen, 1, 500, 300);
    draw(&mut app, &mut phone, false).unwrap();

    let parts = received(&seen, 1);
    let (last, earlier) = parts.split_last().unwrap();
    let shows = |part: &Update| part.cells.iter().any(|cell| cell.symbol == "$");
    let from_earlier = send(&mut app, &mut phone, &seen, 1, key('y', earlier[0].number));
    let from_last = send(&mut app, &mut phone, &seen, 1, key('y', last.number));

    assert!(!earlier.is_empty(), "the update is split");
    assert!(
        !earlier.iter().any(shows) && shows(last),
        "the question is in the last part"
    );
    assert_eq!(from_earlier, Vec::new());
    assert!(
        matches!(
            &from_last[..],
            [Command::Answer {
                answer: PromptAnswer::Yes,
                ..
            }]
        ),
        "{from_last:?}"
    );
}

#[test]
fn a_question_the_input_crowds_off_a_small_phone_screen_isnt_answered() {
    let seen = Rc::default();
    let mut app = approving(&seen);
    app.paste("one\ntwo\nthree\nfour\nfive\nsix");
    let mut phone = None;
    attach(&seen, 1, 20, 8);
    draw(&mut app, &mut phone, false).unwrap();

    let number = sent(&seen, 1).last().unwrap().number;
    let commands = send(&mut app, &mut phone, &seen, 1, key('y', number));

    let screen = painted(&sent(&seen, 1).iter().collect::<Vec<_>>()).join("\n");
    assert!(!screen.contains("cargo test"), "{screen}");
    assert_eq!(commands, Vec::new());
}

#[test]
fn a_phone_types_on_and_sends_a_draft_that_crowds_the_plans_offer_off_its_screen() {
    let seen = Rc::default();
    let mut app = app(&seen);
    app.paste("/plan add a flag");
    app.key(KeyEvent::from(KeyCode::Enter));
    app.apply(&turn_finished(TurnEnd::Completed));
    assert!(app.question().is_some(), "the offer");
    app.paste("one\ntwo\nthree\nfour\nfive\nsix");
    let mut phone = None;
    attach(&seen, 1, 20, 8);
    draw(&mut app, &mut phone, false).unwrap();

    let number = sent(&seen, 1).last().unwrap().number;
    let typed = send(&mut app, &mut phone, &seen, 1, key('!', number));
    assert_eq!(typed, Vec::new());
    let enter = Event::Key {
        key: Key {
            code: Code::Enter,
            modifiers: 0,
        },
        seen: number,
    };
    let sent = send(&mut app, &mut phone, &seen, 1, enter);
    assert!(
        matches!(&sent[..], [Command::Submit(sent)] if sent.text.ends_with("six!")),
        "{sent:?}"
    );
}

#[test]
fn find_from_the_phone_moves_the_phones_view_and_esc_at_the_desk_keeps_it_whole() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let text: Vec<String> = (1..=30).map(|n| format!("paragraph {n}")).collect();
    app.apply(&turn_started());
    app.apply(&delta(1, &format!("{}\n\nnext", text.join("\n\n"))));
    let mut phone = None;
    attach(&seen, 1, 40, 12);
    let mut screen = desk(&mut app, 40, 12);
    draw(&mut app, &mut phone, false).unwrap();
    let find = Event::Prompt {
        number: 7,
        text: "/find paragraph 3".to_owned(),
    };
    assert_eq!(send(&mut app, &mut phone, &seen, 1, find), Vec::new());
    draw(&mut app, &mut phone, true).unwrap();
    screen.draw(&mut app, Instant::now()).unwrap();
    let on_phone = painted(&sent(&seen, 1).iter().collect::<Vec<_>>());
    assert!(
        on_phone
            .iter()
            .any(|row| row.starts_with("Find: paragraph 3")),
        "{on_phone:?}"
    );
    assert!(
        !desk_rows(&screen)
            .iter()
            .any(|row| row.starts_with("Find:")),
        "{:?}",
        desk_rows(&screen)
    );
    assert!(app.expanded());
    // A search at the desk opened and closed leaves the phone's.
    app.searching(false, true);
    app.searching(false, false);
    assert!(app.expanded(), "the phone still searches");
    // The phone gone, its search goes too, and output collapses again.
    seen.borrow_mut().phone = None;
    draw(&mut app, &mut phone, true).unwrap();
    assert!(!app.expanded());
}

#[test]
fn find_from_the_phone_does_nothing_over_a_list() {
    let seen = Rc::default();
    let mut app = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 12);
    draw(&mut app, &mut phone, false).unwrap();
    app.submit("/theme".to_owned());
    let find = Event::Prompt {
        number: 7,
        text: "/find anything".to_owned(),
    };
    send(&mut app, &mut phone, &seen, 1, find);
    draw(&mut app, &mut phone, true).unwrap();
    let on_phone = painted(&sent(&seen, 1).iter().collect::<Vec<_>>());
    assert!(
        !on_phone.iter().any(|row| row.starts_with("Find:")),
        "{on_phone:?}"
    );
}

#[test]
fn a_question_with_a_long_reason_still_fits_and_is_answered_from_a_phone() {
    let reason = "`cargo test` needs approval; ".repeat(40);
    let seen = Rc::default();
    let mut session = app(&seen);
    let mut phone = None;
    attach(&seen, 1, 40, 16);
    session.apply(&turn_started());
    draw(&mut session, &mut phone, false).unwrap();
    ask_because(&mut session, &reason);
    draw(&mut session, &mut phone, true).unwrap();
    let showing = sent(&seen, 1).last().unwrap().number;

    let answered = send(&mut session, &mut phone, &seen, 1, key('y', showing));

    assert!(
        matches!(
            &answered[..],
            [Command::Answer {
                answer: PromptAnswer::Yes,
                ..
            }]
        ),
        "{answered:?}"
    );
    let mut desk_app = app(&Rc::default());
    desk_app.apply(&turn_started());
    ask_because(&mut desk_app, &reason);
    let shown = desk_rows(&desk(&mut desk_app, 80, 24));
    for line in ["Make this change?", "❯ Yes (y)", "  No (n)"] {
        assert!(shown.iter().any(|row| row == line), "{shown:#?}");
    }
}

#[test]
fn bold_without_a_color_takes_the_themes_text_color_on_the_desk_but_not_on_the_page() {
    use ratatui::style::{Color, Modifier, Style};

    use crate::terminal::guarded::Guarded;
    use crate::theme::{self, Overrides, Role, Theme};
    let mut bold = BufferCell::default();
    bold.set_symbol("C")
        .set_style(Style::new().add_modifier(Modifier::BOLD));
    let size = Size::new(1, 1);
    let desk_fg = |theme, cell: &BufferCell| {
        theme::use_theme(theme, Overrides::new());
        let mut desk = Guarded::new(TestBackend::new(1, 1), size);
        desk.draw(std::iter::once((0, 0, cell))).unwrap();
        desk.inner().buffer()[(0, 0)].fg
    };
    assert_eq!(desk_fg(Theme::Terminal, &bold), Color::Reset);
    for preset in [Theme::Light, Theme::Dark] {
        let drawn = desk_fg(preset, &bold);
        assert_eq!(Some(drawn), theme::style(Role::Working).fg, "{preset:?}");
    }
    let mut red = bold.clone();
    red.set_fg(Color::Red);
    assert_eq!(desk_fg(Theme::Dark, &red), Color::Red);
    let mut page = Guarded::new(Phone::new(size), size);
    page.draw(std::iter::once((0, 0, &bold))).unwrap();
    page.flush().unwrap();
    let cell = &page.inner().updates[0].cells[0];
    assert_eq!(
        cell.style.foreground,
        openclank_noise::update::Color::Default
    );
}
