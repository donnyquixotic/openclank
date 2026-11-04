//! Durable current-session manifests and failure-atomic retained expansion.

use super::*;
use crate::capture::{LineRange, MAX_OUTPUT_TEXT_BYTES, MAX_RESULT_BYTES};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn source(writer: &mut Writer, text: &[u8], state: CaptureState) -> ToolOutcome {
    source_streams(writer, text, state, b"", CaptureState::Complete)
}

fn source_streams(
    writer: &mut Writer,
    text: &[u8],
    state: CaptureState,
    stderr: &[u8],
    stderr_state: CaptureState,
) -> ToolOutcome {
    let op = writer.next_seq();
    writer
        .append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: "source".to_owned(),
            tool: "shell".to_owned(),
            args_display: String::new(),
            origin: Origin::User,
        }))
        .unwrap();
    if !text.is_empty() {
        writer.publish_payload(key(op), text).unwrap();
    }
    if !stderr.is_empty() {
        writer
            .publish_payload(
                PayloadKey::try_from(format!("{}-stderr", op.0)).unwrap(),
                stderr,
            )
            .unwrap();
    }
    let stderr_bytes = u64::try_from(stderr.len()).unwrap();
    let bytes = u64::try_from(text.len()).unwrap();
    let outcome = ToolOutcome {
        op,
        status: ToolStatus::Error,
        reason: None,
        error: Some(ErrorInfo {
            class: ErrorClass::Execution,
            message: "source failed".to_owned(),
        }),
        exit: Some(Exit::Code(7)),
        duration_ms: 15,
        result: Spill::Inline("source result".to_owned()),
        capture: Some(Capture {
            stdout: CaptureStream {
                state,
                bytes_total: bytes,
                bytes_retained: bytes,
            },
            stderr: CaptureStream {
                state: stderr_state,
                bytes_total: stderr_bytes,
                bytes_retained: stderr_bytes,
            },
        }),
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    };
    writer
        .append(RecordBody::ToolOutcome(outcome.clone()))
        .unwrap();
    outcome
}

fn key(op: Op) -> PayloadKey {
    PayloadKey::try_from(format!("{}-stdout", op.0)).unwrap()
}
fn reader(writer: &mut Writer, op: Op) -> OutputReader {
    writer
        .output_reader(op, OutputStream::Stdout)
        .unwrap()
        .unwrap()
}
fn read(reader: OutputReader, from: u64, to: u64) -> Result<OutputView, OutputReadError> {
    reader.read(
        LineRange::new(from, to).unwrap(),
        Instant::now() + Duration::from_secs(60),
        &CancellationToken::new(),
    )
}

#[test]
fn factory_requires_own_settled_capture_and_successful_sync() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let before = fs.steps();
    assert!(
        writer
            .output_reader(Seq(99), OutputStream::Stdout)
            .unwrap()
            .is_none()
    );
    assert_eq!(fs.steps(), before);
    let original = source(&mut writer, b"text\n", CaptureState::Complete);
    fs.plan(0, Fault::Fail);
    assert!(matches!(
        writer.output_reader(original.op, OutputStream::Stdout),
        Err(WriteError::Damaged(_))
    ));
    assert_eq!(fs.steps(), 1, "sync only; no payload read");
    let before = fs.steps();
    assert!(writer.output_reader(Seq(99), OutputStream::Stdout).is_err());
    assert_eq!(fs.steps(), before);
}

#[test]
fn owned_reader_syncs_class_b_and_does_not_block_queued_input() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let original = source(&mut writer, &vec![b'x'; 32 * 1024], CaptureState::Failed);
    let owned = reader(&mut writer, original.op);
    let crashed = fs.crash(0);
    let opened = open(Arc::new(crashed), Arc::clone(writer.redactor()), layout()).unwrap();
    assert!(
        opened
            .records
            .iter()
            .any(|record| record.body == RecordBody::ToolOutcome(original.clone()))
    );
    fs.plan(usize::MAX, Fault::Fail);
    let mut queued = false;
    let result = owned
        .read_checked(LineRange::new(1, 1).unwrap(), || {
            if !queued && fs.steps() >= 2 {
                let RecordBody::UserInput(mut input) = input("queued while reading") else {
                    panic!("input fixture");
                };
                input.state = InputState::Queued;
                writer.append(RecordBody::UserInput(input)).unwrap();
                queued = true;
            }
            Ok(())
        })
        .unwrap();
    assert!(queued);
    assert_eq!(result.info().capture, original.capture.unwrap().stdout);
    assert!(!format!("{result:?}").contains("xxxxx"));
    let crash = fs.crash(0);
    let opened = open(Arc::new(crash), Arc::clone(writer.redactor()), layout()).unwrap();
    assert!(opened.records.iter().any(|record| matches!(&record.body, RecordBody::UserInput(input) if input.text == "queued while reading" && input.state == InputState::Queued)));
}

#[test]
fn live_and_resumed_manifests_match_existing_replay_duplicate_order() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let mut original = source(&mut writer, b"text", CaptureState::Complete);
    original.capture.as_mut().unwrap().stdout = CaptureStream {
        state: CaptureState::Failed,
        bytes_total: 4,
        bytes_retained: 0,
    };
    writer
        .append(RecordBody::ToolOutcome(original.clone()))
        .unwrap();
    assert!(matches!(
        read(reader(&mut writer, original.op), 1, 1),
        Err(OutputReadError::Unavailable)
    ));
    drop(writer);
    let mut opened = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap();
    let layout = layout();
    let replay = Replay::fold(&opened.records, &Payloads::new(&fs, &layout)).unwrap();
    assert_eq!(
        replay.operations.tools[&original.op].outcome.as_ref(),
        Some(&original)
    );
    assert!(matches!(
        read(reader(&mut opened.writer, original.op), 1, 1),
        Err(OutputReadError::Unavailable)
    ));
}

#[test]
fn empty_failed_and_sampled_capture_keep_independent_facts_and_ranges() {
    for state in [CaptureState::Complete, CaptureState::Failed] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let original = source(&mut writer, b"", state);
        fs.put(&layout().payload(&key(original.op)), b"unowned leftover");
        let owned = reader(&mut writer, original.op);
        let before = fs.steps();
        let result = read(owned, 1, 1);
        assert_eq!(fs.steps(), before);
        if state == CaptureState::Complete {
            assert_eq!(result.unwrap().info().view.total_lines, 0);
        } else {
            assert!(matches!(result, Err(OutputReadError::Unavailable)));
        }
    }
    let fs = new_fs();
    let mut writer = create(&fs);
    let text = b"head\n[oclank: 99 bytes omitted]\ntail\n";
    let original = source(&mut writer, text, CaptureState::Sampled);
    let result = read(reader(&mut writer, original.op), 2, 8).unwrap();
    assert_eq!(result.info().view.total_lines, 3);
    assert_eq!(result.info().view.selected_to, Some(3));
    assert_eq!(result.info().capture.state, CaptureState::Sampled);
    let text = result.into_result();
    assert!(text.ends_with("[oclank: 99 bytes omitted]\ntail\n"));
    assert!(text.contains("requested suffix is not present"));
    assert!(matches!(
        read(reader(&mut writer, original.op), 4, 4),
        Err(OutputReadError::RangeUnavailable)
    ));
}

#[test]
fn current_resume_keys_screen_the_whole_payload_before_range_selection() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let text = b"top\nhead-secret\nsecret-tail\nbottom";
    let original = source(&mut writer, text, CaptureState::Failed);
    writer.sync_pending().unwrap();
    drop(writer);
    let mut current = Redactor::new();
    current
        .add_known_spelling("head-secret\nsecret-tail")
        .unwrap();
    let mut opened = open(Arc::new(fs.clone()), Arc::new(current), layout()).unwrap();
    let result = read(reader(&mut opened.writer, original.op), 2, 2).unwrap();
    assert_eq!(result.info().view.total_lines, 3);
    assert_eq!(result.info().capture, original.capture.unwrap().stdout);
    let text = result.into_result();
    assert!(text.ends_with("[REDACTED:credential]\n"));
    assert!(!text.contains("secret-tail"));
    assert_eq!(
        fs.snapshot()[&layout().payload(&key(original.op))],
        b"top\nhead-secret\nsecret-tail\nbottom"
    );
}

#[test]
fn invalid_payload_and_late_io_failure_never_return_the_selected_prefix() {
    for changed in [b"bad\xff".as_slice(), b"short", b"extra-long"] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let original = source(&mut writer, b"text", CaptureState::Complete);
        fs.put(&layout().payload(&key(original.op)), changed);
        assert!(matches!(
            read(reader(&mut writer, original.op), 1, 1),
            Err(OutputReadError::Unavailable)
        ));
        assert!(writer.damage().is_none());
    }
    let fs = new_fs();
    let mut writer = create(&fs);
    let mut text = b"first\n".to_vec();
    text.resize(32 * 1024, b'x');
    let original = source(&mut writer, &text, CaptureState::Complete);
    let owned = reader(&mut writer, original.op);
    fs.plan(5, Fault::Fail);
    let error = read(owned, 1, 1).unwrap_err();
    assert!(matches!(error, OutputReadError::Io(_)));
    assert!(std::error::Error::source(&error).is_some());
    assert_eq!(error.to_string(), "output no longer retained");
    assert!(writer.damage().is_none());
    fs.remove_for_test(&layout().payload(&key(original.op)));
    assert!(matches!(
        read(reader(&mut writer, original.op), 1, 1),
        Err(OutputReadError::Missing(_))
    ));
}

#[test]
fn control_before_and_during_reads_discards_the_pending_view() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let original = source(&mut writer, &vec![b'x'; 32 * 1024], CaptureState::Complete);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let owned = reader(&mut writer, original.op);
    let before = fs.steps();
    assert!(matches!(
        owned.read(
            LineRange::new(1, 1).unwrap(),
            Instant::now() + Duration::from_secs(60),
            &cancel
        ),
        Err(OutputReadError::Cancelled)
    ));
    assert_eq!(fs.steps(), before);
    let owned = reader(&mut writer, original.op);
    let before = fs.steps();
    assert!(matches!(
        owned.read(
            LineRange::new(1, 1).unwrap(),
            Instant::now(),
            &CancellationToken::new()
        ),
        Err(OutputReadError::TimedOut)
    ));
    assert_eq!(fs.steps(), before);
    for timeout in [false, true] {
        let owned = reader(&mut writer, original.op);
        fs.plan(usize::MAX, Fault::Fail);
        let error = owned
            .read_checked(LineRange::new(1, 1).unwrap(), || {
                if fs.steps() >= 3 {
                    if timeout {
                        Err(OutputReadError::TimedOut)
                    } else {
                        Err(OutputReadError::Cancelled)
                    }
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        assert!(matches!(
            (timeout, error),
            (true, OutputReadError::TimedOut) | (false, OutputReadError::Cancelled)
        ));
        assert_eq!(fs.steps(), 3);
    }
}

#[test]
fn control_at_final_empty_capture_boundary_discards_the_completed_result() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let original = source(&mut writer, b"", CaptureState::Complete);
    for timeout in [false, true] {
        let owned = reader(&mut writer, original.op);
        let before = fs.steps();
        let mut checks = 0;
        let result = owned.read_checked(LineRange::new(1, 1).unwrap(), || {
            checks += 1;
            match checks {
                1..=4 => Ok(()),
                _ if timeout => Err(OutputReadError::TimedOut),
                _ => Err(OutputReadError::Cancelled),
            }
        });
        assert_eq!(checks, 5, "last check follows complete result framing");
        assert!(matches!(
            (timeout, result),
            (true, Err(OutputReadError::TimedOut)) | (false, Err(OutputReadError::Cancelled))
        ));
        assert_eq!(fs.steps(), before, "empty capture opens no file");
    }
}

#[test]
fn result_framing_is_screened_whole_and_remains_bounded() {
    for withhold in [false, true] {
        let fs = new_fs();
        let mut redactor = Redactor::new();
        redactor
            .add_known_spelling("view lines 1\nsafe-body")
            .unwrap();
        if withhold {
            redactor
                .add_known_spelling("view; [REDACTED:credential]")
                .unwrap();
        }
        let mut writer =
            Writer::create(Arc::new(fs), Arc::new(redactor), layout(), new_session()).unwrap();
        let original = source(&mut writer, b"safe-body", CaptureState::Complete);
        let result = read(reader(&mut writer, original.op), 1, 1)
            .unwrap()
            .into_result();
        assert!(!result.contains("safe-body"));
        if withhold {
            assert_eq!(result, "[!]");
        }
    }
    let fs = new_fs();
    let mut writer = create(&fs);
    let original = source(
        &mut writer,
        &vec![b'x'; MAX_OUTPUT_TEXT_BYTES + 100],
        CaptureState::Complete,
    );
    let result = read(reader(&mut writer, original.op), 1, 1).unwrap();
    assert!(result.info().view.truncated);
    assert!(result.into_result().len() <= MAX_RESULT_BYTES);
    let error = OutputReadError::Io(io::Error::other("sensitive-cause-value"));
    assert!(!format!("{error:?} {error}").contains("sensitive-cause-value"));
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "sensitive-cause-value"
    );
}

#[test]
fn streams_use_their_own_manifest_and_engine_generated_key() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let original = source_streams(
        &mut writer,
        b"left\n",
        CaptureState::Complete,
        b"warn\n",
        CaptureState::Failed,
    );
    let stdout = read(reader(&mut writer, original.op), 1, 1).unwrap();
    let stderr = read(
        writer
            .output_reader(original.op, OutputStream::Stderr)
            .unwrap()
            .unwrap(),
        1,
        1,
    )
    .unwrap();
    assert_eq!(stdout.info().capture.state, CaptureState::Complete);
    assert_eq!(stderr.info().capture.state, CaptureState::Failed);
    assert_eq!(stderr.info().stream, OutputStream::Stderr);
    assert!(stdout.into_result().ends_with("left\n"));
    assert!(stderr.into_result().ends_with("warn\n"));
}
