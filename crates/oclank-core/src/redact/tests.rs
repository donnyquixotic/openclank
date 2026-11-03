use proptest::prelude::*;

use super::scan::{MAX_RULE_SPAN, MIN_ASSIGNED_VALUE};
use super::*;

const KNOWN: &str = "canary-9f8e7d6c5b4a";

// Split literals, so that the repository's own credential scan passes.
const API_KEY: &str = concat!("sk-", "abcdefghijklmnopqrstuvwxyz0123");
const CLOUD_KEY: &str = concat!("AKIA", "ABCDEFGHIJKLMNOP");
const BOT_TOKEN: &str = concat!("xoxb-", "1234567890");
const RSA_BEGIN: &str = concat!("-----BEGIN RSA ", "PRIVATE KEY-----");
const RSA_END: &str = "-----END RSA PRIVATE KEY-----";
const EC_BEGIN: &str = concat!("-----BEGIN EC ", "PRIVATE KEY-----");
const PLAIN_BEGIN: &str = concat!("-----BEGIN ", "PRIVATE KEY-----");

fn redactor() -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KNOWN).unwrap();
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
fn known_values_are_replaced_wherever_they_appear() {
    let text = format!("Bearer {KNOWN}\nagain {KNOWN}!");
    assert_eq!(
        redactor().redact(&text),
        "Bearer [REDACTED:credential]\nagain [REDACTED:credential]!"
    );
}

#[test]
fn known_values_outside_the_bounds_are_refused() {
    let mut redactor = Redactor::new();
    assert_eq!(
        redactor.add_known_value("  short  "),
        Err(RedactError::TooShort)
    );
    assert_eq!(
        redactor.add_known_value(&"x".repeat(MAX_KNOWN_VALUE_BYTES + 1)),
        Err(RedactError::TooLong)
    );
}

#[test]
fn a_known_value_never_appears_in_debug_output() {
    let shown = format!("{:?}", redactor());
    assert!(shown.contains("known_values: 1"), "{shown}");
    assert!(!shown.contains("canary"), "{shown}");
}

#[test]
fn clean_text_is_borrowed() {
    assert!(matches!(redactor().redact("héllo wörld"), Cow::Borrowed(_)));
}

#[test]
fn well_known_shapes_are_replaced() {
    let cases = [
        (
            format!("{RSA_BEGIN}\nMIIE\n{RSA_END}\nafter"),
            "[REDACTED:private-key]\nafter",
        ),
        (
            format!("aws: {CLOUD_KEY} done"),
            "aws: [REDACTED:cloud-access-key] done",
        ),
        (format!("k={API_KEY} "), "k=[REDACTED:api-key] "),
        (
            "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ".to_owned(),
            "[REDACTED:api-key]",
        ),
        (BOT_TOKEN.to_owned(), "[REDACTED:api-key]"),
        (
            "api_key = \"qwertyuiopasdfgh1234\"\n".to_owned(),
            "api_key = \"[REDACTED:secret-assignment]\"\n",
        ),
        (
            "password: hunter2hunter2hunter2\n".to_owned(),
            "password: [REDACTED:secret-assignment]\n",
        ),
        (
            "\"TOKEN\": \"abcdefghijklmnop1234\"".to_owned(),
            "\"TOKEN\": \"[REDACTED:secret-assignment]\"",
        ),
    ];
    let redactor = Redactor::new();
    for (text, expected) in cases {
        assert_eq!(redactor.redact(&text), expected, "{text}");
    }
}

#[test]
fn a_truncated_private_key_is_covered_to_the_end_of_the_text() {
    assert_eq!(
        Redactor::new().redact(&format!("{PLAIN_BEGIN}\nMIIE")),
        "[REDACTED:private-key]"
    );
}

#[test]
fn a_key_cut_off_inside_a_character_ends_after_that_character() {
    for padding in MAX_RULE_SPAN - PLAIN_BEGIN.len() - 3..=MAX_RULE_SPAN - PLAIN_BEGIN.len() {
        let text = format!("{PLAIN_BEGIN}{}é tail", "a".repeat(padding));
        let redactor = Redactor::new();
        let once = redactor.redact(&text);
        assert!(once.starts_with("[REDACTED:private-key]"), "{padding}");
        assert!(once.ends_with("tail"), "{padding}");
        assert_eq!(streamed(&redactor, &[&text]), once, "{padding}");
    }
}

#[test]
fn every_token_prefix_is_redacted_with_its_tail_and_kept_without_it() {
    let redactor = Redactor::new();
    for (prefix, min_tail) in [
        ("AKIA", 16),
        ("sk-", 20),
        ("ghp_", 20),
        ("gho_", 20),
        ("ghu_", 20),
        ("ghs_", 20),
        ("ghr_", 20),
        ("github_pat_", 20),
        ("glpat-", 20),
        ("AIza", 20),
        ("xoxa-", 10),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("xoxr-", 10),
        ("xoxs-", 10),
    ] {
        let token = format!("{prefix}{}", "A".repeat(min_tail));
        assert!(redactor.finds_credential(&token), "{token}");
        let short = format!("{prefix}{}", "A".repeat(min_tail - 1));
        assert!(!redactor.finds_credential(&short), "{short}");
        let inside_a_word = format!("x{token}");
        assert!(
            !redactor.finds_credential(&inside_a_word),
            "{inside_a_word}"
        );
    }
}

#[test]
fn every_secret_name_marks_an_assignment() {
    let redactor = Redactor::new();
    for name in [
        "api_key",
        "apikey",
        "api-key",
        "secret",
        "token",
        "password",
        "passwd",
        "private_key",
        "access_key",
    ] {
        let assigned = format!("{name} = abcdefghijklmnop1234");
        assert!(redactor.finds_credential(&assigned), "{assigned}");
        let longer_name = format!("{name}_id = abcdefghijklmnop1234");
        assert!(!redactor.finds_credential(&longer_name), "{longer_name}");
    }
}

#[test]
fn a_secret_name_holds_text_only_as_far_as_the_rule_span() {
    let redactor = Redactor::new();
    let mut stream = redactor.stream();
    let mut released = stream.push("password");
    for _ in 0..=MAX_RULE_SPAN / 1024 {
        released.push_str(&stream.push(&" ".repeat(1024)));
    }
    assert!(released.starts_with("password "), "the name is still held");
}

#[test]
fn an_assignment_matches_only_inside_the_rule_span() {
    let redactor = Redactor::new();
    let value = "abcdefghijklmnop1234";
    let shortest_value_fits = MAX_RULE_SPAN - "password".len() - "= ".len() - MIN_ASSIGNED_VALUE;
    let assigned = |spaces: usize| format!("password{}= {value};", " ".repeat(spaces));
    assert!(redactor.finds_credential(&assigned(shortest_value_fits)));
    assert!(!redactor.finds_credential(&assigned(shortest_value_fits + 1)));
    assert!(!redactor.finds_credential(&assigned(MAX_RULE_SPAN)));
}

#[test]
fn the_stream_agrees_with_one_pass_around_the_assignment_limit() {
    let redactor = Redactor::new();
    let value = "abcdefghijklmnop1234";
    let fits = MAX_RULE_SPAN - "password".len() - "= ".len() - value.len();
    for spaces in fits - 2..=fits + value.len() {
        let text = format!("password{}= {value};", " ".repeat(spaces));
        for split in [8, 8 + spaces, 8 + spaces + 2, 8 + spaces + 10] {
            let once = redactor.redact(&text);
            let chunks = [&text[..split], &text[split..]];
            assert_eq!(streamed(&redactor, &chunks), once, "{spaces} at {split}");
        }
    }
}

#[test]
fn a_quoted_value_runs_to_its_closing_quote() {
    let redactor = Redactor::new();
    for (text, expected) in [
        (
            r#"password = "correct!horse!battery!staple";"#,
            r#"password = "[REDACTED:secret-assignment]";"#,
        ),
        (
            "secret: 'p@ss#word$with%symbols&99'\n",
            "secret: '[REDACTED:secret-assignment]'\n",
        ),
        (
            r#"token = "abc\"def!ghi\"jkl!mno" tail"#,
            r#"token = "[REDACTED:secret-assignment]" tail"#,
        ),
        (
            "password = \"sécret!sécret!sécret!\"",
            "password = \"[REDACTED:secret-assignment]\"",
        ),
    ] {
        assert!(redactor.finds_credential(text), "{text}");
        assert_eq!(redactor.redact(text), expected, "{text}");
    }
}

#[test]
fn a_quoted_value_that_reads_as_text_is_left_alone() {
    let redactor = Redactor::new();
    for text in [
        r#"password = "Enter your password here!""#,
        r#"token: "tab	separated-but-still-text""#,
        r#"token = "https://api.vendor.test/v1/session""#,
        r#"secret = "${{ secrets.DEPLOY_KEY_FOR_PRODUCTION }}""#,
        r#"secret = "${DEPLOY_KEY_FOR_PRODUCTION}""#,
        r#"password = "<the password of the admin user>""#,
        r#"password = "<PASSWORD_OF_THE_ADMIN_USER>""#,
        r#"api_key = "{{API_KEY_FROM_THE_ENVIRONMENT}}""#,
        r#"token = "%DEPLOY_KEY_FOR_PRODUCTION%""#,
        r#"password = "short!""#,
    ] {
        assert!(!redactor.finds_credential(text), "{text}");
    }
}

#[test]
fn a_quote_that_never_closes_falls_back_to_the_bare_value() {
    let redactor = Redactor::new();
    assert_eq!(
        redactor.redact("password = \"abcdefghijklmnop1234!more\nnext"),
        "password = \"[REDACTED:secret-assignment]!more\nnext"
    );
    assert_eq!(
        redactor.redact("password = \"abcdefghijklmnop1234"),
        "password = \"[REDACTED:secret-assignment]"
    );
}

#[test]
fn an_escaped_newline_still_ends_a_quoted_value() {
    let redactor = Redactor::new();
    let text = "password = \"abcdefghijklmnop1234\\\ncontinued\"";
    let expected = "password = \"[REDACTED:secret-assignment]\\\ncontinued\"";
    assert!(redactor.finds_credential(text));
    assert_eq!(redactor.redact(text), expected);
    for split in 0..=text.len() {
        let out = streamed(&redactor, &[&text[..split], &text[split..]]);
        assert_eq!(out, expected, "split at {split}");
    }
}

#[test]
fn a_quoted_value_split_across_chunks_never_escapes() {
    let redactor = Redactor::new();
    let text = r#"a password = "correct!horse!battery!staple" b"#;
    for split in 0..=text.len() {
        let out = streamed(&redactor, &[&text[..split], &text[split..]]);
        assert_eq!(
            out, r#"a password = "[REDACTED:secret-assignment]" b"#,
            "split at {split}"
        );
    }
}

#[test]
fn an_open_quote_holds_text_only_as_far_as_the_rule_span() {
    let redactor = Redactor::new();
    let mut stream = redactor.stream();
    let mut released = stream.push("password = \"");
    for _ in 0..=MAX_RULE_SPAN / 1024 {
        released.push_str(&stream.push(&"!".repeat(1024)));
    }
    assert!(
        released.starts_with("password = \"!"),
        "the name is still held"
    );
}

#[test]
fn held_text_never_appears_in_debug_output() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push(API_KEY), "");
    let shown = format!("{stream:?}");
    assert!(shown.contains("held_bytes"), "{shown}");
    assert!(!shown.contains("abcdefghij"), "{shown}");
}

#[test]
fn ordinary_text_is_left_alone() {
    let redactor = Redactor::new();
    for text in [
        "fn tokenize(input: &str) -> Vec<Token>",
        "token_id = 42",
        "api_key = \"${API_KEY}\"",
        "secret = \"your-secret-here-please\"",
        "the task-force risk-free",
        "password = short",
        concat!("ask-", "anything-you-like-to-ask-today"),
        concat!("xsk-", "abcdefghijklmnopqrstuvwxyz0123"),
        "-----BEGIN CERTIFICATE-----",
    ] {
        assert!(!redactor.finds_credential(text), "{text}");
        assert_eq!(redactor.redact(text), text);
    }
}

#[test]
fn prose_is_released_at_once() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(
        stream.push("The parser is fixed. "),
        "The parser is fixed. "
    );
    assert_eq!(stream.push("Run the tests\n"), "Run the tests\n");
    assert!(!stream.changed());
}

#[test]
fn the_start_of_a_possible_secret_waits_for_more_text() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push("say sk-"), "say ");
    assert_eq!(stream.push("cret"), "");
    assert_eq!(stream.push(" things."), "sk-cret things.");

    let mut stream = redactor.stream();
    assert_eq!(stream.push("the password"), "the ");
    assert_eq!(stream.push(" is here."), "password is here.");

    let mut stream = redactor.stream();
    assert_eq!(stream.push("id canary-9f"), "id ");
    assert_eq!(stream.push("00."), "canary-9f00.");
}

#[test]
fn a_secret_split_across_chunks_never_escapes() {
    let redactor = redactor();
    let text = format!("start {KNOWN} end");
    for split in 0..=text.len() {
        let out = streamed(&redactor, &[&text[..split], &text[split..]]);
        assert_eq!(out, "start [REDACTED:credential] end", "split at {split}");
    }
}

#[test]
fn a_private_key_split_across_chunks_never_escapes() {
    let redactor = Redactor::new();
    let text = format!("a\n{EC_BEGIN}\nMHQC\n-----END EC PRIVATE KEY-----\nb");
    for split in 0..=text.len() {
        let out = streamed(&redactor, &[&text[..split], &text[split..]]);
        assert_eq!(out, "a\n[REDACTED:private-key]\nb", "split at {split}");
    }
}

#[test]
fn what_precedes_a_chunk_still_decides_a_token_start() {
    assert_eq!(
        streamed(&Redactor::new(), &["x", API_KEY, " "]),
        format!("x{API_KEY} ")
    );
}

#[test]
fn the_stream_reports_whether_it_changed_anything() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    stream.push(KNOWN);
    stream.push(" and more");
    stream.finish();
    assert!(stream.changed());
}

#[test]
fn a_held_secret_flushed_by_finish_counts_as_a_change() {
    let redactor = redactor();
    let mut stream = redactor.stream();
    assert_eq!(stream.push(KNOWN), "");
    assert_eq!(stream.finish(), "[REDACTED:credential]");
    assert!(stream.changed());
}

/// Text built from pieces that exercise every rule and their near misses.
fn fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(KNOWN.to_owned()),
        Just("canary-".to_owned()),
        Just(API_KEY.to_owned()),
        Just("sk-".to_owned()),
        Just(CLOUD_KEY.to_owned()),
        Just("password = ".to_owned()),
        Just("Token: \"".to_owned()),
        Just("correct!horse!battery!".to_owned()),
        Just("\"".to_owned()),
        Just("\\\"".to_owned()),
        Just("\\\n".to_owned()),
        Just("abcdefghijklmnop1234".to_owned()),
        Just(format!("{RSA_BEGIN}\n")),
        Just(format!("{RSA_END}\n")),
        Just("-----BEGIN ".to_owned()),
        Just("é".to_owned()),
        "[ a-z\n]{0,12}",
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
    fn redacted_text_holds_no_known_value(pieces in proptest::collection::vec(fragment(), 0..12)) {
        let text = pieces.concat();
        prop_assert!(!redactor().redact(&text).contains(KNOWN));
    }
}

#[test]
fn a_spelling_is_held_exactly_as_given() {
    let mut redactor = Redactor::new();
    redactor.add_known_spelling(" a space").unwrap();
    assert_eq!(
        redactor.redact("it has a space here"),
        "it has[REDACTED:credential] here"
    );
    assert_eq!(redactor.redact("a space"), "a space");
    assert_eq!(
        Redactor::new().add_known_spelling(" a spac"),
        Err(RedactError::TooShort)
    );
    assert_eq!(
        Redactor::new().add_known_spelling(&"k".repeat(MAX_KNOWN_VALUE_BYTES + 1)),
        Err(RedactError::TooLong)
    );
    assert!(
        Redactor::new()
            .add_known_spelling(&"k".repeat(MAX_KNOWN_VALUE_BYTES))
            .is_ok()
    );
}

#[test]
fn a_message_redaction_cannot_clear_is_withheld_whole() {
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("hunter2-hunter2").unwrap();
    assert_eq!(
        redactor.screen("the key hunter2-hunter2 failed"),
        "the key [REDACTED:credential] failed"
    );
    assert_eq!(redactor.screen("nothing here"), "nothing here");
    // A held spelling that a replacement recreates.
    redactor.add_known_spelling("credential").unwrap();
    assert_eq!(redactor.screen("a credential"), WITHHELD_MESSAGE);
    let mut spanning = Redactor::new();
    spanning.add_known_spelling("hunter2-hunter2").unwrap();
    spanning.add_known_spelling("ntial] tail").unwrap();
    assert_eq!(spanning.screen("hunter2-hunter2 tail"), WITHHELD_MESSAGE);
}

#[test]
fn every_marker_is_listed() {
    for kind in [
        RedactionKind::KnownValue,
        RedactionKind::PrivateKey,
        RedactionKind::CloudAccessKey,
        RedactionKind::ApiKey,
        RedactionKind::Assignment,
    ] {
        assert!(MARKERS.contains(&kind.marker()), "{kind:?}");
    }
    assert!(MARKERS.contains(&WITHHELD));
    assert!(WITHHELD_MESSAGE.len() < MIN_KNOWN_VALUE_BYTES);
}

#[test]
fn a_line_is_screened_with_its_line_ending() {
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("8 bytes\n").unwrap();
    assert_eq!(
        redactor.screen_line("it is shorter than 8 bytes"),
        "it is shorter than [REDACTED:credential]\n"
    );
    assert_eq!(redactor.screen_line("plain"), "plain\n");
    // A line feed put back after a redaction cannot complete a value.
    let mut tail = Redactor::new();
    tail.add_known_spelling("hunter2-hunter2").unwrap();
    tail.add_known_spelling("credential]\n").unwrap();
    assert_eq!(tail.screen_line("x hunter2-hunter2"), "[!]\n");
    redactor.add_known_spelling("credential").unwrap();
    assert_eq!(redactor.screen_line("a credential"), "[!]\n");
    // The redaction took the line feed, and putting it back would spell a
    // held value.
    let mut taken = Redactor::new();
    taken.add_known_spelling("8 bytes\n").unwrap();
    taken.add_known_spelling("[REDACTED:credential]\n").unwrap();
    assert_eq!(taken.screen_line("x 8 bytes"), "[!]\n");
}
