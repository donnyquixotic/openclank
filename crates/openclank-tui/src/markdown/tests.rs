use insta::assert_debug_snapshot;
use ratatui::buffer::Buffer;

use super::render;
use crate::testing::{draw, texts};

fn shown(source: &str) -> Vec<String> {
    texts(&render(source), 60)
}

fn drawn(source: &str, width: u16) -> Buffer {
    draw(&render(source), width)
}

#[test]
fn draws_the_common_blocks_and_their_styles() {
    let source = "# Title\n\nSome *em*, **strong**, `code` and ~~gone~~.\n\n## Steps\n\n1. first\n2. second\n   - nested\n\n> quoted\n> twice\n\n```rust\nfn main() {\n\n}\n```\n\n---\n\nend";
    assert_debug_snapshot!(drawn(source, 32));
}

#[test]
fn keeps_line_breaks_inside_a_paragraph() {
    assert_eq!(
        shown("first line\nsecond line"),
        ["first line", "second line"]
    );
}

#[test]
fn draws_a_table_in_columns_with_a_rule_under_its_head() {
    assert_eq!(
        shown(
            "| Name | Count | Note |\n|---|---:|:---:|\n| apples | 3 | `ripe` |\n| kiwis | 12 | x |"
        ),
        [
            "Name   │ Count │ Note",
            "───────┼───────┼─────",
            "apples │     3 │ ripe",
            "kiwis  │    12 │  x",
        ]
    );
    let drawn = drawn("| a | b |\n|---|---|\n| 1 | 2 |", 20);
    assert!(
        drawn[(0, 0)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    assert!(
        !drawn[(0, 2)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
}

#[test]
fn draws_a_quote_in_italics() {
    let drawn = drawn("> quoted", 20);
    assert!(
        drawn[(2, 0)]
            .modifier
            .contains(ratatui::style::Modifier::ITALIC)
    );
}

#[test]
fn numbers_a_list_from_its_start() {
    assert_eq!(shown("3. c\n4. d"), ["3. c", "4. d"]);
}

#[test]
fn hangs_a_wrapped_item_under_its_text() {
    assert_eq!(
        texts(&render("- one two three four"), 12),
        ["• one two", "  three four"]
    );
}

#[test]
fn separates_paragraphs_of_a_loose_item_inside_the_item() {
    assert_eq!(
        shown("- first\n\n  more\n- second"),
        ["• first", "", "  more", "• second"]
    );
}

#[test]
fn keeps_blank_lines_inside_code() {
    assert_eq!(shown("```\na\n\nb\n```"), ["  a", "  ", "  b"]);
}

#[test]
fn marks_a_blank_row_inside_a_quote_with_its_bar() {
    assert_eq!(shown("> a\n>\n> b"), ["│ a", "│", "│ b"]);
}

#[test]
fn names_a_link_destination_unless_the_text_is_it() {
    assert_eq!(
        shown("[docs](https://example.com) and <https://example.com>"),
        ["docs (https://example.com) and https://example.com"]
    );
}

#[test]
fn shows_an_image_by_its_description() {
    assert_eq!(shown("![a cat](cat.png)"), ["[image: a cat]"]);
}

#[test]
fn shows_html_as_written() {
    assert_eq!(shown("<b>bold</b> text"), ["<b>bold</b> text"]);
}

#[test]
fn decodes_entities_and_escapes_as_markdown_does() {
    // The screen check in the transcript exists because of these two.
    assert_eq!(shown("a &amp; b \\* c &#65;"), ["a & b * c A"]);
}
