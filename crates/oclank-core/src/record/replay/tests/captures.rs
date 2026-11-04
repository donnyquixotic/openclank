//! Strict capture availability without rewriting historical execution facts.

use crate::record::sim::Fault;

use super::*;

fn capture(state: CaptureState, bytes: u64) -> CaptureStream {
    CaptureStream {
        state,
        bytes_total: 1,
        bytes_retained: bytes,
    }
}

fn key() -> PayloadKey {
    PayloadKey::try_from("9-stdout".to_owned()).unwrap()
}

#[test]
fn positive_capture_requires_exact_length_and_strict_utf8_for_every_state() {
    let fs = SimFs::new();
    let layout = layout();
    let payloads = Payloads::new(&fs, &layout);
    for state in [
        CaptureState::Complete,
        CaptureState::Sampled,
        CaptureState::Failed,
    ] {
        for padding in 8188..8194 {
            let text = format!("{}é界🦀\u{fffd}\n", "x".repeat(padding));
            fs.put(&layout.payload(&key()), text.as_bytes());
            let bytes = u64::try_from(text.len()).unwrap();
            assert!(payloads.capture_available(&key(), capture(state, bytes)));
            for recorded in [bytes - 1, bytes + 1] {
                assert!(!payloads.capture_available(&key(), capture(state, recorded)));
            }
        }
        for bytes in [
            b"invalid\xff".as_slice(),
            b"trailing\xf0\x9f",
            b"\x80valid suffix",
        ] {
            fs.put(&layout.payload(&key()), bytes);
            assert!(
                !payloads
                    .capture_available(&key(), capture(state, u64::try_from(bytes.len()).unwrap()))
            );
        }
    }
}

#[test]
fn zero_capture_opens_nothing_and_untrusted_lengths_do_not_size_allocations() {
    let fs = SimFs::new();
    let layout = layout();
    fs.put(&layout.payload(&key()), b"unowned leftover\xff");
    let payloads = Payloads::new(&fs, &layout);
    let before = fs.steps();
    assert!(payloads.capture_available(&key(), capture(CaptureState::Complete, 0)));
    assert!(!payloads.capture_available(&key(), capture(CaptureState::Failed, 0)));
    assert!(!payloads.capture_available(&key(), capture(CaptureState::Sampled, 0)));
    assert!(!payloads.capture_available(&key(), capture(CaptureState::Complete, u64::MAX)));
    assert_eq!(fs.steps(), before);
    assert!(!payloads.capture_available(&key(), capture(CaptureState::Complete, u64::MAX - 1)));
    fs.put(&layout.payload(&key()), &vec![b'x'; 32 * 1024]);
    fs.plan(usize::MAX, Fault::Fail);
    assert!(!payloads.capture_available(&key(), capture(CaptureState::Complete, 1)));
    assert_eq!(fs.steps(), 2, "open and one read of at most two bytes");
}

#[test]
fn capture_read_errors_discard_the_view_but_interruption_retries() {
    let fs = SimFs::new();
    let layout = layout();
    let bytes = vec![b'x'; 32 * 1024];
    fs.put(&layout.payload(&key()), &bytes);
    let payloads = Payloads::new(&fs, &layout);
    let capture = capture(CaptureState::Failed, u64::try_from(bytes.len()).unwrap());
    for at in [0, 1, 2, 5] {
        fs.plan(at, Fault::Fail);
        assert!(!payloads.capture_available(&key(), capture), "step {at}");
    }
    for at in [1, 2, 5] {
        fs.plan(at, Fault::Interrupt);
        assert!(payloads.capture_available(&key(), capture), "step {at}");
    }
    fs.remove_for_test(&layout.payload(&key()));
    assert!(!payloads.capture_available(&key(), capture));
}

fn outcome(op: Op, capture: Capture, text: String) -> ToolOutcome {
    ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: Some(Exit::Code(0)),
        duration_ms: 7,
        result: Spill::Inline(text),
        capture: Some(capture),
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    }
}

fn finish(session: Session) -> (Replay, SimFs) {
    let Session { fs, mut writer } = session;
    writer.sync_pending().unwrap();
    drop(writer);
    (replay_of(&fs), fs)
}

#[test]
fn replay_preserves_whole_historical_text_and_metadata_when_capture_is_missing() {
    for model in [false, true] {
        let mut session = Session::new();
        let origin = if model {
            let request = session.reserve(Purpose::Turn);
            let output = session.output(request, vec![tool_use("call_1", json!({}))]);
            model_origin(output)
        } else {
            Origin::User
        };
        let op = session.call("call_1", "shell", origin, "command");
        let prefix = "Applicable guidance and control notice stay whole.\n".repeat(3500);
        let capture = Capture {
            stdout: capture(CaptureState::Complete, 4),
            stderr: capture(CaptureState::Failed, 3),
        };
        let appended = session
            .writer
            .append(RecordBody::ToolOutcome(outcome(
                op,
                capture,
                prefix.clone(),
            )))
            .unwrap();
        let RecordBody::ToolOutcome(expected) = appended.record.body else {
            panic!("outcome fixture");
        };
        let stderr = PayloadKey::try_from(format!("{}-stderr", op.0)).unwrap();
        session.fs.put(&layout().payload(&stderr), b"\xffrr");
        let (replay, _) = finish(session);
        assert_eq!(
            replay.operations.tools[&op].outcome.as_ref(),
            Some(&expected)
        );
        let stdout_key = format!("{}-stdout", op.0);
        let stderr_key = format!("{}-stderr", op.0);
        assert_eq!(
            replay.payloads_missing,
            [stderr_key.clone(), stdout_key.clone()]
        );
        let expected = format!(
            "{prefix}\n[output no longer retained: {stdout_key}]\n[output no longer retained: {stderr_key}]"
        );
        if model {
            assert!(
                matches!(&replay.conversation[1].content[0], ContentBlock::ToolResult { text, is_error: false, .. } if text == &expected)
            );
        } else {
            assert!(
                matches!(&replay.conversation[0].content[1], ContentBlock::Text { text } if text == &expected)
            );
        }
    }
}

#[test]
fn a_failed_positive_prefix_is_available_and_failed_zero_owns_no_file() {
    let mut session = Session::new();
    let op = session.call("user", "shell", Origin::User, "command");
    let stdout = PayloadKey::try_from(format!("{}-stdout", op.0)).unwrap();
    let stderr = PayloadKey::try_from(format!("{}-stderr", op.0)).unwrap();
    let text = "prefix\n[oclank: 99 bytes omitted]\ntail";
    session.fs.put(&layout().payload(&stdout), text.as_bytes());
    session
        .fs
        .put(&layout().payload(&stderr), b"unowned leftover");
    session.append(RecordBody::ToolOutcome(outcome(
        op,
        Capture {
            stdout: capture(CaptureState::Failed, u64::try_from(text.len()).unwrap()),
            stderr: capture(CaptureState::Failed, 0),
        },
        "execution result".to_owned(),
    )));
    let (replay, fs) = finish(session);
    assert_eq!(replay.payloads_missing, Vec::<String>::new());
    assert_eq!(
        texts(&replay),
        [format!(
            "[you ran: command]|execution result\n[output no longer retained: {}-stderr]",
            op.0
        )]
    );
    assert!(fs.snapshot().contains_key(&layout().payload(&stdout)));
    assert!(!fs.snapshot().contains_key(&layout().payload(&stderr)));
}

#[test]
fn missing_arguments_do_not_hide_a_missing_capture_notice() {
    let mut session = Session::new();
    let request = session.reserve(Purpose::Turn);
    let output = session.output(
        request,
        vec![tool_use("call_1", json!({"text": "x".repeat(OVER_INLINE)}))],
    );
    let op = session.call("call_1", "shell", model_origin(output), "command");
    session.append(RecordBody::ToolOutcome(outcome(
        op,
        Capture {
            stdout: capture(CaptureState::Complete, 1),
            stderr: capture(CaptureState::Complete, 0),
        },
        "execution result".to_owned(),
    )));
    remove_payload(&session, &format!("{}-block-0", output.0));
    let (replay, _) = finish(session);
    let expected = format!(
        "arguments unavailable after resume\n[output no longer retained: {}-stdout]",
        op.0
    );
    assert!(
        matches!(&replay.conversation[1].content[0], ContentBlock::ToolResult { text, is_error: true, .. } if text == &expected)
    );
}
