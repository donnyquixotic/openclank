use openclank_core::redact::Redactor;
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
        .map(|(line, _)| line.to_string())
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
    assert_eq!(lines(&input, 20), ["❯   "]);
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
    assert_eq!(lines(&input, 40), ["❯ éllo wörd"]);
    input.key(ctrl('e'));
    input.key(ctrl('w'));
    assert_eq!(lines(&input, 40), ["❯ éllo "]);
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
    assert_eq!(lines(&input, 40), ["❯ abX", "  cdef"]);
    input.key(key(KeyCode::Up));
    assert_eq!(lines(&input, 40), ["❯ first"]);
    input.key(key(KeyCode::Down));
    assert_eq!(lines(&input, 40), ["❯ abX", "  cdef"]);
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
    assert_eq!(seen, ["❯ three", "❯ two", "❯ one", "❯ one"]);
    for _ in 0..3 {
        input.key(key(KeyCode::Down));
    }
    assert_eq!(lines(&input, 40), ["❯ draft"]);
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
    assert_eq!(lines(&input, 6), ["❯ abcd", "  efg"]);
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
fn wraps_at_the_last_space_and_the_cursor_moves_with_its_word() {
    let mut input = typed("add a route now");
    assert_eq!(lines(&input, 10), ["❯ add a ", "  route ", "  now"]);
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(5, 2))
    );
    input.key(key(KeyCode::Home));
    for _ in 0..7 {
        input.key(key(KeyCode::Right));
    }
    // On the `o` of "route", carried down with its word.
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(3, 1))
    );
    input.key(key(KeyCode::Left));
    input.key(key(KeyCode::Left));
    // On the space before it, which stays above.
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(7, 0))
    );
}

#[test]
fn a_word_longer_than_the_line_still_breaks_inside_it() {
    let input = typed("go abcdefghij");
    assert_eq!(lines(&input, 10), ["❯ go ", "  abcdefgh", "  ij"]);
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(4, 2))
    );
}

#[test]
fn a_space_past_the_edge_leaves_the_word_that_filled_the_line() {
    let input = typed("hello world ");
    assert_eq!(lines(&input, 13), ["❯ hello world", "   "]);
    assert_eq!(
        input.layout(13, &Redactor::new()).1,
        Some(Position::new(3, 1))
    );
}

#[test]
fn wide_words_wrap_whole_and_the_cursor_moves_with_them() {
    let mut input = typed("日本 語の文");
    assert_eq!(lines(&input, 10), ["❯ 日本 ", "  語の文"]);
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(8, 1))
    );
    input.key(key(KeyCode::Left));
    assert_eq!(
        input.layout(10, &Redactor::new()).1,
        Some(Position::new(6, 1))
    );
}

#[test]
fn wide_characters_wrap_whole() {
    let input = typed("日本語");
    assert_eq!(lines(&input, 6), ["❯ 日本", "  語"]);
    assert_eq!(
        input.layout(6, &Redactor::new()).1,
        Some(Position::new(4, 1))
    );
}

#[test]
fn shows_a_pasted_escape_without_sending_it() {
    let mut input = Input::default();
    input.paste("a\u{1b}[2J\tb");
    assert_eq!(lines(&input, 40), ["❯ a\u{FFFD}[2J b"]);
    assert_eq!(
        submit(&mut input),
        Edit::Submitted("a\u{1b}[2J\tb".to_owned())
    );
}

#[test]
fn lays_out_graphemes_by_the_cells_ratatui_gives_them() {
    let mut marks = Input::default();
    marks.paste("\u{FF8A}\u{FF9E}\u{FF8A}\u{FF9E}");
    assert_eq!(
        lines(&marks, 7),
        ["❯ \u{FF8A}\u{FF9E}", "  \u{FF8A}\u{FF9E}"]
    );
    assert_eq!(
        marks.layout(7, &Redactor::new()).1,
        Some(Position::new(5, 1))
    );
    let mut accent = Input::default();
    accent.paste("e\u{301}x");
    accent.key(key(KeyCode::Home));
    accent.key(key(KeyCode::Right));
    assert_eq!(
        accent.layout(20, &Redactor::new()).1,
        Some(Position::new(2, 0))
    );
    let mut hidden = Input::default();
    hidden.paste("a\u{200B}b");
    assert_eq!(lines(&hidden, 20), ["❯ ab"]);
    hidden.key(key(KeyCode::Left));
    assert_eq!(
        hidden.layout(20, &Redactor::new()).1,
        Some(Position::new(3, 0))
    );
}

#[test]
fn a_narrow_input_cuts_its_prompt_and_stands_in_for_what_cannot_fit() {
    let input = typed("\u{754C}a");
    // The last line is the cursor's, after a full one.
    assert_eq!(lines(&input, 2), ["❯\u{FFFD}", " a", " "]);
    assert_eq!(lines(&input, 1), ["\u{FFFD}", "a", ""]);
    assert_eq!(input.layout(0, &Redactor::new()), (Vec::new(), None));
}

#[test]
fn a_key_is_drawn_as_the_marker_and_submitted_as_typed() {
    let mut redactor = Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let mut input = Input::default();
    input.paste("use abcdefgh-1234 now");
    let (lines, cursor) = input.layout(60, &redactor);
    let shown: Vec<String> = lines.iter().map(|(line, _)| line.to_string()).collect();
    assert_eq!(shown, ["❯ use [REDACTED:credential] now"]);
    assert_eq!(cursor, Some(Position::new(31, 0)));
    for _ in 0..6 {
        input.key(key(KeyCode::Left));
    }
    // Inside the key, the cursor sits after its marker.
    assert_eq!(input.layout(60, &redactor).1, Some(Position::new(27, 0)));
    assert_eq!(
        submit(&mut input),
        Edit::Submitted("use abcdefgh-1234 now".to_owned())
    );
}

/// An input whose history holds `sent`, oldest first, with `draft` written.
fn with_history(sent: &[&str], draft: &str) -> Input {
    let mut input = Input::default();
    for text in sent {
        input.remember((*text).to_owned());
    }
    input.paste(draft);
    input
}

fn type_in(input: &mut Input, text: &str) {
    for c in text.chars() {
        input.key(key(KeyCode::Char(c)));
    }
}

#[test]
fn a_draft_cleared_into_the_history_comes_back_with_up() {
    let mut input = typed("half a thought");
    input.clear_into_history();
    assert!(input.is_empty());
    input.key(key(KeyCode::Up));
    assert_eq!(input.text().0, "half a thought");
    // Blank text isn't kept.
    let mut input = typed("  ");
    input.clear_into_history();
    input.key(key(KeyCode::Up));
    assert_eq!(input.text().0, "");
}

#[test]
fn ctrl_r_finds_the_newest_match_steps_older_and_enter_takes_it_unsent() {
    let mut input = with_history(&["fix the parser", "add tests", "fix the docs"], "draft");
    input.key(ctrl('r'));
    assert!(input.searching());
    assert_eq!(lines(&input, 40), ["search: ", "❯ fix the docs"]);
    type_in(&mut input, "fix");
    assert_eq!(lines(&input, 40), ["search: fix", "❯ fix the docs"]);
    let cursor = input.layout(40, &Redactor::new()).1;
    assert_eq!(cursor, Some(Position::new(11, 0)));
    input.key(ctrl('r'));
    assert_eq!(lines(&input, 40), ["search: fix", "❯ fix the parser"]);
    // The oldest match stays.
    input.key(ctrl('r'));
    assert_eq!(lines(&input, 40)[1], "❯ fix the parser");
    assert_eq!(submit(&mut input), Edit::Edited);
    assert!(!input.searching());
    assert_eq!(input.text(), ("fix the parser", true));
}

#[test]
fn esc_or_ctrl_c_gives_the_draft_back_and_a_query_nothing_holds_says_so() {
    for close in [key(KeyCode::Esc), ctrl('c')] {
        let mut input = with_history(&["add tests"], "draft");
        input.key(ctrl('r'));
        type_in(&mut input, "zz");
        assert_eq!(lines(&input, 40), ["search: zz", "no match"]);
        input.key(KeyCode::Backspace.into());
        input.key(KeyCode::Backspace.into());
        assert_eq!(lines(&input, 40)[1], "❯ add tests");
        input.key(close);
        assert!(!input.searching());
        assert_eq!(input.text().0, "draft");
    }
}
