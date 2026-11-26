//! A rejected call's display, measured as the line holds it.

use super::*;

fn display_of(redactor: &Redactor, raw: &str) -> String {
    let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    match &done(run(redactor, events).1).content[..] {
        [ContentBlock::ToolUse { display, .. }] => display.clone().unwrap(),
        other => panic!("expected one call, got {other:?}"),
    }
}

#[test]
fn a_key_is_redacted_before_a_display_is_cut_and_in_a_named_stop() {
    let key = "hunter2-hunter2";
    let mut redactor = Redactor::new();
    redactor.add_key(key).unwrap();
    // The key's last byte would fall past the 4 KiB bound of a display.
    let raw = format!("{}{key}", "y".repeat(4096 - key.len() + 1));
    let display = display_of(&redactor, &raw);
    assert!(!display.contains("hunter2-hunter"), "{display}");
    assert!(display.starts_with(&"y".repeat(4082)));
    // A named stop reason is redacted too.
    let mut events = vec![started(), text("x")];
    events.extend(tail(StopReason::Other(format!("odd {key}"))));
    let Some(StopReason::Other(named)) = done(run(&redactor, events).1).stop else {
        panic!("a named stop");
    };
    assert_eq!(named, "odd [REDACTED:credential]");
}

#[test]
fn a_display_is_cut_to_its_bound_at_a_character_boundary() {
    let redactor = Redactor::new();
    let plain = "y".repeat(4097);
    assert_eq!(display_of(&redactor, &plain), "y".repeat(4096));
    // A three-byte character that would straddle the bound is left out.
    let straddling = format!("{}é€", "y".repeat(4093));
    assert_eq!(
        display_of(&redactor, &straddling),
        format!("{}é", "y".repeat(4093))
    );
}
