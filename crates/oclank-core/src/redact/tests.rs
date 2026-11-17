use proptest::prelude::*;

use super::*;

const KEY: &str = "canary-9f8e7d6c5b4a";

fn redactor() -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
    redactor
}

fn streamed(redactor: &Redactor, chunks: &[&str]) -> String {
    let mut stream = redactor.stream();
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&stream.push(chunk));
    }
    out.push_str(&stream.finish());
    out
}

#[test]
fn a_key_is_replaced_wherever_it_appears() {
    let text = format!("Bearer {KEY}\nagain {KEY}!");
    assert_eq!(
        redactor().redact(&text),
        "Bearer [REDACTED:credential]\nagain [REDACTED:credential]!"
    );
}

#[test]
fn nothing_but_a_key_is_rewritten() {
    let shaped = concat!(
        "sk-",
        "abcdefghijklmnopqrstuvwxyz0123 password = hunter2hunter2"
    );
    assert!(matches!(redactor().redact(shaped), Cow::Borrowed(_)));
    assert!(matches!(Redactor::new().redact(KEY), Cow::Borrowed(_)));
}

#[test]
fn a_key_outside_the_bounds_is_refused() {
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_key("short"), Err(RedactError::TooShort));
    assert_eq!(
        redactor.add_key(&"x".repeat(MAX_KEY_BYTES + 1)),
        Err(RedactError::TooLong)
    );
}

#[test]
fn a_key_is_held_exactly_as_given() {
    let mut redactor = Redactor::new();
    redactor.add_key(" a space").unwrap();
    assert_eq!(
        redactor.redact("it has a space here"),
        "it has[REDACTED:credential] here"
    );
}

#[test]
fn the_longest_key_at_a_point_wins() {
    let mut redactor = Redactor::new();
    redactor.add_key("abcdefgh").unwrap();
    redactor.add_key("abcdefgh-longer").unwrap();
    assert_eq!(
        redactor.redact("x abcdefgh-longer y abcdefgh"),
        "x [REDACTED:credential] y [REDACTED:credential]"
    );
}

#[test]
fn neither_a_key_nor_held_text_appears_in_debug_output() {
    let shown = format!("{:?}", redactor());
    assert!(shown.contains("keys: 1"), "{shown}");
    assert!(!shown.contains("canary"), "{shown}");
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push("canary-9f"), "");
    assert!(!format!("{stream:?}").contains("canary"));
}

#[test]
fn prose_is_released_at_once_and_the_start_of_a_key_waits() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push("Hello, wor"), "Hello, wor");
    assert_eq!(stream.push("ld. The key is canary-9f"), "ld. The key is ");
    assert_eq!(stream.push("8e7d6c5b4a."), "[REDACTED:credential].");
    assert_eq!(stream.push(" Not canar"), " Not ");
    assert_eq!(stream.push("ies."), "canaries.");
    assert_eq!(stream.finish(), "");
}

#[test]
fn a_key_split_across_chunks_never_escapes() {
    let text = format!("x {KEY} y");
    for at in 1..text.len() {
        let out = streamed(&redactor(), &[&text[..at], &text[at..]]);
        assert_eq!(out, "x [REDACTED:credential] y", "split at {at}");
    }
}

#[test]
fn a_whole_key_is_held_whole_while_another_could_start_inside_it() {
    let mut redactor = Redactor::new();
    redactor.add_key("abcdefgh").unwrap();
    redactor.add_key("efghijkl").unwrap();
    let mut stream = redactor.stream();
    assert_eq!(stream.push("x abcdefgh"), "x ");
    assert_eq!(stream.push("ijkl"), "[REDACTED:credential]ijkl");
    assert_eq!(stream.finish(), "");
}

#[test]
fn a_held_key_is_redacted_by_finish() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push(&KEY[..10]), "");
    assert_eq!(stream.finish(), &KEY[..10]);
    assert_eq!(stream.push(KEY), "[REDACTED:credential]");
}

/// Text built from the key, the starts of it, and other text.
fn fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(KEY.to_owned()),
        Just("canary-".to_owned()),
        Just("canary-9f8e".to_owned()),
        Just("é".to_owned()),
        "[ a-z\n-]{0,12}",
    ]
}

proptest! {
    #[test]
    fn any_chunking_gives_the_same_text_as_one_pass(
        pieces in proptest::collection::vec(fragment(), 0..12),
        cuts in proptest::collection::vec(any::<prop::sample::Index>(), 0..12),
    ) {
        let redactor = redactor();
        let text = pieces.concat();
        let mut points: Vec<usize> = cuts.iter().map(|cut| cut.index(text.len() + 1)).collect();
        points.retain(|point| text.is_char_boundary(*point));
        points.sort_unstable();
        let mut chunks = Vec::new();
        let mut from = 0;
        for point in points {
            chunks.push(&text[from..point]);
            from = point;
        }
        chunks.push(&text[from..]);
        prop_assert_eq!(streamed(&redactor, &chunks), redactor.redact(&text));
    }

    #[test]
    fn redacted_text_holds_no_key(pieces in proptest::collection::vec(fragment(), 0..12)) {
        let text = pieces.concat();
        prop_assert!(!redactor().redact(&text).contains(KEY));
    }
}
