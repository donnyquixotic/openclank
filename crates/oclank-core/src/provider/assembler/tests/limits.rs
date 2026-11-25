//! The bound on a call's arguments, which `write`'s content limit is.

use super::*;

#[test]
fn a_calls_arguments_hold_at_their_bound_and_fail_one_byte_past_it() {
    let redactor = Redactor::new();
    let at = |events: Vec<StreamEvent>| {
        let mut events = events;
        events.extend(tail(StopReason::End));
        run(&redactor, events).1
    };
    let filler = format!("{{\"k\":\"{}\"}}", "b".repeat(MAX_ARGS_BYTES - 8));
    assert_eq!(filler.len(), MAX_ARGS_BYTES);
    let edge = done(at(vec![started(), call(0, "a"), args(0, &filler), end(0)]));
    assert_eq!(calls(&edge)[0].1, Disposition::Executable);
    let past = vec![started(), call(0, "a"), args(0, &filler), args(0, " ")];
    let (_, error) = failed(at(past));
    assert_eq!(invalid(&error), InvalidReason::Oversized);
}
