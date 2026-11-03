use oclank_core::redact::Redactor;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use super::{Edit, Input};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn typed(text: &str) -> Input {
    let mut input = Input::default();
    for c in text.chars() {
        input.key(key(KeyCode::Char(c)));
    }
    input
}

fn submit(input: &mut Input) -> Edit {
    input.key(key(KeyCode::Enter))
}

fn lines(input: &Input, width: u16) -> Vec<String> {
    input
        .layout(width, &Redactor::new())
        .0
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn enter_submits_and_clears() {
    let mut input = typed("hello");
    assert_eq!(submit(&mut input), Edit::Submitted("hello".to_owned()));
    assert!(input.is_empty());
}

#[test]
fn blank_text_is_not_submitted() {
    let mut input = typed("  ");
    assert_eq!(submit(&mut input), Edit::Edited);
    assert_eq!(lines(&input, 20), ["›   "]);
}

#[test]
fn starts_a_new_line_three_ways() {
    let mut input = typed("a\\");
    assert_eq!(submit(&mut input), Edit::Edited);
    input.key(key(KeyCode::Char('b')));
    input.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
    input.key(key(KeyCode::Char('c')));
    input.key(ctrl('j'));
    input.key(key(KeyCode::Char('d')));
    assert_eq!(submit(&mut input), Edit::Submitted("a\nb\nc\nd".to_owned()));
}

#[test]
fn a_backslash_before_the_end_is_text() {
    let mut input = typed("a\\b");
    input.key(key(KeyCode::Left));
    assert_eq!(submit(&mut input), Edit::Submitted("a\\b".to_owned()));
}

#[test]
fn edits_by_character_and_by_line() {
    let mut input = typed("héllo wörld");
    input.key(key(KeyCode::Left));
    input.key(key(KeyCode::Backspace));
    input.key(key(KeyCode::Home));
    input.key(key(KeyCode::Delete));
    assert_eq!(lines(&input, 40), ["› éllo wörd"]);
    input.key(ctrl('e'));
    input.key(ctrl('w'));
    assert_eq!(lines(&input, 40), ["› éllo "]);
    input.key(ctrl('a'));
    input.key(ctrl('k'));
    assert!(input.is_empty());
    let mut input = typed("one two");
    input.key(ctrl('u'));
    assert!(input.is_empty());
}

#[test]
fn up_and_down_move_between_lines_before_recalling() {
    let mut input = typed("first");
    submit(&mut input);
    for c in "ab\ncdef".chars() {
        if c == '\n' {
            input.key(ctrl('j'));
        } else {
            input.key(key(KeyCode::Char(c)));
        }
    }
    input.key(key(KeyCode::Up));
    input.key(key(KeyCode::Char('X')));
    assert_eq!(lines(&input, 40), ["› abX", "  cdef"]);
    input.key(key(KeyCode::Up));
    assert_eq!(lines(&input, 40), ["› first"]);
    input.key(key(KeyCode::Down));
    assert_eq!(lines(&input, 40), ["› abX", "  cdef"]);
}

#[test]
fn recalls_history_newest_first_and_restores_the_draft() {
    let mut input = Input::default();
    for text in ["one", "two", "two", "three"] {
        input.paste(text);
        submit(&mut input);
    }
    input.paste("draft");
    let mut seen = Vec::new();
    for _ in 0..4 {
        input.key(key(KeyCode::Up));
        seen.extend(lines(&input, 40));
    }
    assert_eq!(seen, ["› three", "› two", "› one", "› one"]);
    for _ in 0..3 {
        input.key(key(KeyCode::Down));
    }
    assert_eq!(lines(&input, 40), ["› draft"]);
}

#[test]
fn a_paste_keeps_its_lines() {
    let mut input = Input::default();
    input.paste("a\r\nb\rc");
    assert_eq!(submit(&mut input), Edit::Submitted("a\nb\nc".to_owned()));
}

#[test]
fn modified_letters_are_not_typed() {
    let mut input = Input::default();
    assert_eq!(input.key(ctrl('x')), Edit::Ignored);
    assert_eq!(
        input.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
        Edit::Ignored
    );
    assert!(input.is_empty());
}

#[test]
fn wraps_by_character_and_places_the_cursor() {
    let mut input = typed("abcdefg");
    assert_eq!(
        input.layout(6, &Redactor::new()).1,
        Some(Position::new(5, 1))
    );
    assert_eq!(lines(&input, 6), ["› abcd", "  efg"]);
    input.key(key(KeyCode::Home));
    assert_eq!(
        input.layout(6, &Redactor::new()).1,
        Some(Position::new(2, 0))
    );
    input.key(key(KeyCode::End));
    input.key(key(KeyCode::Char('h')));
    assert_eq!(
        input.layout(6, &Redactor::new()).1,
        Some(Position::new(2, 2))
    );
}

#[test]
fn wide_characters_wrap_whole() {
    let input = typed("日本語");
    assert_eq!(lines(&input, 6), ["› 日本", "  語"]);
    assert_eq!(
        input.layout(6, &Redactor::new()).1,
        Some(Position::new(4, 1))
    );
}

#[test]
fn shows_a_pasted_escape_without_sending_it() {
    let mut input = Input::default();
    input.paste("a\u{1b}[2J\tb");
    assert_eq!(lines(&input, 40), ["› a\u{FFFD}[2J b"]);
    assert_eq!(
        submit(&mut input),
        Edit::Submitted("a\u{1b}[2J\tb".to_owned())
    );
}

const KEY: &str = "abcdefgh-1234";

fn screened() -> Redactor {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(KEY), Ok(()));
    redactor
}

fn shown(input: &Input, redactor: &Redactor) -> Vec<String> {
    input
        .layout(40, redactor)
        .0
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn masks_a_known_value_however_it_got_into_the_input() {
    let redactor = screened();
    let mut pasted = Input::default();
    pasted.paste(&format!("use {KEY}\nplease"));
    assert_eq!(
        shown(&pasted, &redactor),
        ["› •••••••••••••••••", "  ••••••"]
    );
    assert_eq!(pasted.layout(40, &redactor).1, Some(Position::new(8, 1)));
    let mut typed = typed(&KEY[..KEY.len() - 1]);
    assert_eq!(shown(&typed, &redactor), ["› abcdefgh-123"]);
    typed.key(key(KeyCode::Char('4')));
    assert_eq!(shown(&typed, &redactor), ["› •••••••••••••"]);
    assert_eq!(submit(&mut typed), Edit::Submitted(KEY.to_owned()));
    typed.key(key(KeyCode::Up));
    assert_eq!(shown(&typed, &redactor), ["› •••••••••••••"]);
}

#[test]
fn screens_the_input_as_drawn_without_masking_what_is_harmless() {
    let redactor = screened();
    let mut joined = Input::default();
    joined.paste("abcdefgh\u{200B}-1234");
    assert_eq!(shown(&joined, &redactor), ["› ••••••••••••••"]);
    let mut accented = Input::default();
    accented.paste("cafe\u{301} abcdefgh");
    assert_eq!(shown(&accented, &redactor), ["› cafe\u{301} abcdefgh"]);
}

#[test]
fn lays_out_graphemes_by_the_cells_ratatui_gives_them() {
    let none = Redactor::new();
    let mut marks = Input::default();
    marks.paste("\u{FF8A}\u{FF9E}\u{FF8A}\u{FF9E}");
    assert_eq!(
        lines(&marks, 7),
        ["› \u{FF8A}\u{FF9E}", "  \u{FF8A}\u{FF9E}"]
    );
    assert_eq!(marks.layout(7, &none).1, Some(Position::new(5, 1)));
    let mut accent = Input::default();
    accent.paste("e\u{301}x");
    accent.key(key(KeyCode::Home));
    accent.key(key(KeyCode::Right));
    assert_eq!(accent.layout(20, &none).1, Some(Position::new(2, 0)));
    let mut hidden = Input::default();
    hidden.paste("a\u{200B}b");
    assert_eq!(lines(&hidden, 20), ["› ab"]);
    hidden.key(key(KeyCode::Left));
    assert_eq!(hidden.layout(20, &none).1, Some(Position::new(3, 0)));
}

#[test]
fn a_narrow_input_cuts_its_prompt_and_stands_in_for_what_cannot_fit() {
    let none = Redactor::new();
    let input = typed("\u{754C}a");
    // The last line is the cursor's, after a full one.
    assert_eq!(lines(&input, 2), ["›\u{FFFD}", " a", " "]);
    assert_eq!(lines(&input, 1), ["\u{FFFD}", "a", ""]);
    assert_eq!(input.layout(0, &none), (Vec::new(), None));
}

#[test]
fn masks_a_known_value_a_soft_wrap_splits() {
    let redactor = screened();
    let mut input = Input::default();
    input.paste(KEY);
    let shown: Vec<String> = input
        .layout(8, &redactor)
        .0
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(shown, ["› ••••••", "  ••••••", "  •"]);
}

#[test]
fn reads_the_input_whole_before_a_narrow_width_stands_in_for_a_grapheme() {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value("abcdefgh"), Ok(()));
    let mut input = Input::default();
    input.paste("abcdefgh\u{FF9E}");
    for width in [3, 40] {
        let (lines, cursor) = input.layout(width, &redactor);
        let shown: String = lines.iter().map(ToString::to_string).collect();
        assert_eq!(shown.matches('•').count(), 9, "at {width}: {shown:?}");
        assert!(cursor.is_some());
    }
    assert_eq!(
        submit(&mut input),
        Edit::Submitted("abcdefgh\u{FF9E}".to_owned())
    );
}
