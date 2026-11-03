//! Both sides of the bound of the credential claim: what one decoding of
//! each held form catches, and what lies outside it and is not claimed.

use super::*;

const SECRET: &str = "hunter2-hunter2";

fn knowing() -> Redactor {
    let mut redactor = Redactor::new();
    redactor.add_known_value(SECRET).unwrap();
    redactor
}

fn disposition_of(redactor: &Redactor, raw: &str) -> Disposition {
    let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    calls(&done(run(redactor, events).1))[0].1
}

#[test]
fn encodings_outside_the_bound_are_not_claimed() {
    let redactor = knowing();
    let outside = [
        concat!("{\"x\":\"aHVudGVyMi1odW50ZXI", "y\"}"),
        "{\"x\":\"%68unter2-hunter2\"}",
        "{\"x\":\"68756e746572322d68756e74657232\"}",
        "{\"x\":\"\\\\\\\\u0068unter2-hunter2\"}",
    ];
    for raw in outside {
        assert_unchanged(&redactor, raw);
    }
}

/// `raw` stays executable with exactly the arguments it parses to.
fn assert_unchanged(redactor: &Redactor, raw: &str) {
    let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    let [(_, disposition, parsed)] = calls(&done(run(redactor, events).1)).try_into().unwrap();
    assert_eq!(disposition, Disposition::Executable, "{raw}");
    assert_eq!(
        parsed,
        serde_json::from_str::<JsonObject>(raw).unwrap(),
        "{raw}"
    );
}

#[test]
fn a_lone_surrogate_is_kept_as_it_arrived_and_screening_reads_past_it() {
    let redactor = knowing();
    let lone = "\\ud83d";
    assert!(!screen::hides_credential(&redactor, lone));
    assert!(screen::hides_credential(
        &redactor,
        &format!("{lone}{SECRET}")
    ));
    let raw = format!("{{\"x\":\"{lone}\"}}");
    let mut events = vec![started(), call(0, "a"), args(0, &raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let display = completion.content.iter().find_map(|block| match block {
        ContentBlock::ToolUse { display, .. } => display.clone(),
        _ => None,
    });
    assert_eq!(display.as_deref(), Some(raw.as_str()), "kept as it arrived");
}

#[test]
fn prose_is_redacted_as_it_reads_and_never_decoded() {
    let redactor = knowing();
    let escaped = "\\u0068unter2-hunter2";
    let mut events = vec![started(), text(escaped)];
    events.extend(tail(StopReason::End));
    let completion = done(run(&redactor, events).1);
    assert_eq!(
        completion.content,
        [ContentBlock::Text {
            text: escaped.to_owned()
        }]
    );
}

#[test]
fn backslashes_that_spell_no_escape_are_not_credentials() {
    let redactor = knowing();
    for raw in [
        "{\"path\":\"C:\\\\users\\\\me\"}",
        "{\"pattern\":\"\\\\d+\\\\s\"}",
        "{\"x\":\"a\\\\u12\"}",
    ] {
        assert_unchanged(&redactor, raw);
    }
}

#[test]
fn a_known_value_written_as_a_json_number_is_caught_in_the_raw_text() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("98765432109876").unwrap();
    assert_eq!(
        disposition_of(&redactor, "{\"x\":98765432109876}"),
        Disposition::NotExecutable(RejectReason::Credential)
    );
}

#[test]
fn a_long_rejected_display_is_cut_and_one_carrying_a_credential_is_the_marker() {
    let redactor = knowing();
    let long = format!("{{\"x\":\"{}\"", "y".repeat(5 * 1024));
    let withheld = format!("{{\"x\":\"{}{SECRET}\"", "y".repeat(5 * 1024));
    let mut events = vec![
        started(),
        call(0, "a"),
        args(0, &long),
        end(0),
        call(1, "b"),
        args(1, &withheld),
        end(1),
    ];
    events.extend(tail(StopReason::ToolUse));
    let completion = done(run(&redactor, events).1);
    let displays: Vec<&str> = completion
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { display, .. } => display.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(displays.len(), 2);
    assert_eq!(
        encoded_len(displays[0]),
        4 * 1024,
        "the bound is on the encoded length"
    );
    assert!(long.starts_with(displays[0]));
    assert_eq!(displays[1], "[withheld: it carried a credential]");
}

#[test]
fn a_json_round_trip_keeps_a_literal_escape_so_the_screening_decoding_is_the_engines_own() {
    let literal = "\\u0068unter2-hunter2";
    let serialized = serde_json::to_string(literal).unwrap();
    assert_eq!(serialized, "\"\\\\u0068unter2-hunter2\"");
    assert_eq!(
        serde_json::from_str::<String>(&serialized).unwrap(),
        literal
    );
    assert!(screen::hides_credential(&knowing(), literal));
}

#[test]
fn a_credential_in_arguments_that_are_not_an_object_takes_precedence() {
    let redactor = knowing();
    for raw in [
        "[\"\\\\u0068unter2-hunter2\"]",
        "\"\\\\u0068unter2-hunter2\"",
    ] {
        let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
        events.extend(tail(StopReason::ToolUse));
        let completion = done(run(&redactor, events).1);
        assert_eq!(
            calls(&completion)[0].1,
            Disposition::NotExecutable(RejectReason::Credential),
            "{raw}"
        );
        let display = completion.content.iter().find_map(|block| match block {
            ContentBlock::ToolUse { display, .. } => display.clone(),
            _ => None,
        });
        assert_eq!(
            display.as_deref(),
            Some("[withheld: it carried a credential]")
        );
    }
}

#[test]
fn a_stop_label_is_checked_as_delivered_and_decoded_once_and_never_parsed() {
    let redactor = knowing();
    let stop = |label: &str| {
        let mut events = vec![started(), text("t")];
        events.extend(tail(StopReason::Other(label.to_owned())));
        done(run(&redactor, events).1).stop
    };
    let parsed_only = "{\"x\":\"\\\\u0068unter2-hunter2\"}";
    assert_eq!(
        stop(parsed_only),
        Some(StopReason::Other(parsed_only.to_owned())),
        "finding it would take a parse and another decoding"
    );
    assert_eq!(
        stop("\\u0068unter2-hunter2"),
        Some(StopReason::Other(
            "[withheld: it carried a credential]".to_owned()
        ))
    );
}
