//! The record bound of one completion: the block cap, and the strings that
//! never spill measured as the line holds them.

use super::*;

fn reasoning(chunk: &str) -> StreamEvent {
    StreamEvent::ReasoningDelta(chunk.to_owned())
}

fn opaque(n: usize) -> StreamEvent {
    StreamEvent::Opaque(ContentBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: json!(n),
    })
}

/// One-byte deltas alternating between text and reasoning, a block each.
fn alternating(count: usize) -> Vec<StreamEvent> {
    (0..count)
        .map(|n| {
            if n % 2 == 0 {
                text("t")
            } else {
                reasoning("r")
            }
        })
        .collect()
}

fn the_cap_fails_the_stream_keeping_every_block_before_it(events: Vec<StreamEvent>) {
    let mut events = events;
    events.insert(0, started());
    events.extend(tail(StopReason::End));
    let (partial, error) = failed(run(&Redactor::new(), events).1);
    assert_eq!(invalid(&error), InvalidReason::Oversized);
    let partial = partial.unwrap();
    assert!(partial.partial);
    assert_eq!(partial.content.len(), MAX_BLOCKS);
}

#[test]
fn alternating_deltas_reach_the_cap_and_the_next_run_fails_the_stream() {
    let mut events = vec![started()];
    events.extend(alternating(MAX_BLOCKS));
    events.extend(tail(StopReason::End));
    assert_eq!(
        done(run(&Redactor::new(), events).1).content.len(),
        MAX_BLOCKS
    );

    the_cap_fails_the_stream_keeping_every_block_before_it(alternating(MAX_BLOCKS + 1));
    // A delta that continues the open run starts no block.
    let mut events = alternating(MAX_BLOCKS);
    events.push(reasoning("more"));
    events.insert(0, started());
    events.extend(tail(StopReason::End));
    assert_eq!(
        done(run(&Redactor::new(), events).1).content.len(),
        MAX_BLOCKS
    );
}

#[test]
fn opaque_blocks_and_calls_count_toward_the_cap() {
    let mut events: Vec<StreamEvent> = (0_u32..32)
        .flat_map(|n| [call(n, &format!("c{n}")), args(n, "{}"), end(n)])
        .collect();
    events.extend((0..MAX_BLOCKS - 32).map(opaque));
    let mut over = events.clone();
    events.insert(0, started());
    events.extend(tail(StopReason::ToolUse));
    assert_eq!(
        done(run(&Redactor::new(), events).1).content.len(),
        MAX_BLOCKS
    );

    over.push(opaque(0));
    the_cap_fails_the_stream_keeping_every_block_before_it(over);
    the_cap_fails_the_stream_keeping_every_block_before_it((0..=MAX_BLOCKS).map(opaque).collect());
    let mut runs = alternating(MAX_BLOCKS);
    runs.push(call(0, "c0"));
    the_cap_fails_the_stream_keeping_every_block_before_it(runs);
}

#[test]
fn an_id_or_name_is_bounded_as_encoded_on_the_line() {
    let quotes = |n: usize| "\"".repeat(n);
    let named = |id: String, name: String| {
        let mut events = vec![
            started(),
            StreamEvent::ToolCallStart { index: 0, id, name },
            args(0, "{}"),
            end(0),
        ];
        events.extend(tail(StopReason::ToolUse));
        calls(&done(run(&Redactor::new(), events).1))[0].1
    };
    assert_eq!(
        named(quotes(128), "read".to_owned()),
        Disposition::Executable
    );
    assert_eq!(named("a".to_owned(), quotes(128)), Disposition::Executable);
    let unparsed = Disposition::NotExecutable(RejectReason::Unparsed);
    assert_eq!(named(quotes(129), "read".to_owned()), unparsed);
    assert_eq!(named("a".to_owned(), quotes(129)), unparsed);
}

fn display_of(redactor: &Redactor, raw: &str) -> String {
    let mut events = vec![started(), call(0, "a"), args(0, raw), end(0)];
    events.extend(tail(StopReason::ToolUse));
    match &done(run(redactor, events).1).content[..] {
        [ContentBlock::ToolUse { display, .. }] => display.clone().unwrap(),
        other => panic!("expected one call, got {other:?}"),
    }
}

#[test]
fn a_display_is_cut_to_its_encoded_bound_at_a_character_boundary() {
    let redactor = Redactor::new();
    let control = "\u{1}".repeat(683);
    assert_eq!(display_of(&redactor, &control), "\u{1}".repeat(682));
    let plain = "y".repeat(4097);
    assert_eq!(display_of(&redactor, &plain), "y".repeat(4096));
    // A three-byte character that would straddle the bound is left out.
    let straddling = format!("{}é€", "y".repeat(4093));
    assert_eq!(
        display_of(&redactor, &straddling),
        format!("{}é", "y".repeat(4093))
    );
    let quotes = "\"".repeat(4096);
    assert_eq!(display_of(&redactor, &quotes), "\"".repeat(2048));
}

#[test]
fn a_cut_that_reads_as_a_credential_is_withheld_whole() {
    let redactor = Redactor::new();
    // Whole, the quoted value holds a space, so it is no assignment; cut
    // before its closing quote, it reads as a bare one.
    let raw = format!("password=\"{} {}\"", "k".repeat(20), "y".repeat(5 * 1024));
    assert!(!redactor.finds_credential(&raw));
    assert_eq!(
        display_of(&redactor, &raw),
        "[withheld: it carried a credential]"
    );
}

#[test]
fn the_encoded_length_is_what_the_record_encoder_writes() {
    let mut every: String = (0_u8..=0x7f).map(char::from).collect();
    every.push_str("é€😀\u{2028}\u{feff}");
    for c in every.chars() {
        let text = c.to_string();
        let written = serde_json::to_string(&text).unwrap().len() - 2;
        assert_eq!(encoded_len(&text), written, "{c:?}");
    }
    assert_eq!(
        encoded_len(&every),
        serde_json::to_string(&every).unwrap().len() - 2
    );
}

#[test]
fn a_stop_label_whose_cut_reads_as_a_credential_is_withheld_whole() {
    let redactor = Redactor::new();
    for key in ["password", "api\\u005fkey"] {
        // Whole, the quoted value holds a space and closes; cut to 256
        // bytes before its closing quote, it reads as a bare assignment.
        let label = format!("{key}=\"{} {}\"", "k".repeat(20), "y".repeat(300));
        assert!(!redactor.finds_credential(&label));
        let mut events = vec![started(), text("x")];
        events.extend(tail(StopReason::Other(label)));
        let completion = done(run(&redactor, events).1);
        assert_eq!(
            completion.stop,
            Some(StopReason::Other(
                "[withheld: it carried a credential]".to_owned()
            ))
        );
    }
}
